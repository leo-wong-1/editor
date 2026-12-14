use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use actions::editor::FoldAll;
use actions::editor::RevealInFileManager;
use actions::editor::ToggleFold;
use actions::editor::ToggleFoldAll;
use actions::editor::ToggleTestReferences;
use actions::editor::UnfoldAll;
use actions::pane::RevealInProjectPanel;
use actions::workspace::CopyPath;
use actions::workspace::CopyRelativePath;
use actions::workspace::OpenInTerminal;
use actions::workspace::OpenTerminal;
use buffer_diff::BufferDiffSnapshot;
use file_icons::FileIcons;
use git::status::FileStatus;
use gpui::Action as _;
use gpui::AnyElement;
use gpui::App;
use gpui::AvailableSpace;
use gpui::ClickEvent;
use gpui::ClipboardItem;
use gpui::Entity;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Focusable as _;
use gpui::Hitbox;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::Modifiers;
use gpui::MouseButton;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::SharedString;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::Window;
use gpui::div;
use gpui::size;
use language::BufferSnapshot;
use language::DiskState;
use language::File;
use multi_buffer::Anchor;
use multi_buffer::ExcerptBoundaryInfo;
use multi_buffer::MultiBuffer;
use rustc_hash::FxHashMap;
use text::BufferId;
use ui::ButtonCommon as _;
use ui::ButtonLike;
use ui::ButtonStyle;
use ui::Clickable as _;
use ui::Color;
use ui::ContextMenu;
use ui::DiffStat;
use ui::FixedWidth as _;
use ui::Icon;
use ui::IconButton;
use ui::IconSize;
use ui::Indicator;
use ui::Label;
use ui::LabelCommon as _;
use ui::PopoverMenu;
use ui::PopoverMenuHandle;
use ui::Tooltip;
use ui::font;
use ui::h_flex;
use ui::rems_from_px;
use ui::right_click_menu;
use ui::text_for_keystroke;
use ui::utils;
use ui::utils::WithRemSize;
use ui::v_flex;
use worktree::Entry;

use super::BlockLayout;
use super::EditorElement;
use crate::BUFFER_HEADER_PADDING;
use crate::DisplayRow;
use crate::Editor;
use crate::EditorSnapshot;
use crate::FILE_HEADER_HEIGHT;
use crate::JumpData;
use crate::MULTI_BUFFER_EXCERPT_HEADER_HEIGHT;
use crate::StickyHeaderExcerpt;
use crate::scroll::ScrollOffset;
use crate::scroll::ScrollPixelOffset;

impl EditorElement {
    pub(super) const fn should_show_buffer_headers(&self) -> bool {
        self.split_side.is_none()
    }

    pub(super) fn layout_sticky_buffer_header(
        &self,
        StickyHeaderExcerpt { excerpt }: StickyHeaderExcerpt<'_>,
        scroll_position: gpui::Point<ScrollOffset>,
        line_height: Pixels,
        right_margin: Pixels,
        snapshot: &EditorSnapshot,
        hitbox: &Hitbox,
        selected_buffer_ids: &[BufferId],
        blocks: &[BlockLayout],
        latest_selection_anchors: &FxHashMap<BufferId, Anchor>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let jump_data = header_jump_data(
            snapshot,
            DisplayRow(scroll_position.y as u32),
            FILE_HEADER_HEIGHT + MULTI_BUFFER_EXCERPT_HEADER_HEIGHT,
            excerpt,
            latest_selection_anchors,
        );

        let selected = selected_buffer_ids.contains(&excerpt.buffer_id());

        let available_width = hitbox.bounds.size.width - right_margin;

        let mut header = div()
            .w_full()
            .child(render_buffer_header(&self.editor, excerpt, false, selected, 1, jump_data, window, cx))
            .into_any_element();

        let (own_line, next_header_row) = sticky_header_neighbours(
            blocks.iter().filter_map(|block| Some((block.row?.0, block.header_line?.0))),
            scroll_position.y,
        );
        let mut origin = hitbox.origin;
        origin.y += sticky_header_top(scroll_position.y, line_height, own_line, next_header_row);

        let size = size(AvailableSpace::Definite(available_width), AvailableSpace::MinContent);

        header.prepaint_as_root(origin, size, window, cx);

        header
    }
}

pub(crate) fn header_jump_data(
    editor_snapshot: &EditorSnapshot,
    block_row_start: DisplayRow,
    height: u32,
    first_excerpt: &ExcerptBoundaryInfo,
    latest_selection_anchors: &FxHashMap<BufferId, Anchor>,
) -> JumpData {
    let multibuffer_snapshot = editor_snapshot.buffer_snapshot();
    let buffer = first_excerpt.buffer(multibuffer_snapshot);
    let (jump_anchor, jump_buffer, excerpt_start) = if let Some(anchor) =
        latest_selection_anchors.get(&first_excerpt.buffer_id())
        && let Some((jump_anchor, selection_buffer)) = multibuffer_snapshot.anchor_to_buffer_anchor(*anchor)
    {
        let jump_offset = text::ToOffset::to_offset(&jump_anchor, selection_buffer);
        let selection_excerpt_start = multibuffer_snapshot
            .excerpts_for_buffer(jump_anchor.buffer_id)
            .find(|excerpt| {
                let start = text::ToOffset::to_offset(&excerpt.context.start, selection_buffer);
                let end = text::ToOffset::to_offset(&excerpt.context.end, selection_buffer);
                start <= jump_offset && jump_offset <= end
            })
            .map_or(first_excerpt.range.context.start, |excerpt| excerpt.context.start);
        (jump_anchor, selection_buffer, selection_excerpt_start)
    } else {
        (first_excerpt.range.primary.start, buffer, first_excerpt.range.context.start)
    };
    let jump_position = text::ToPoint::to_point(&jump_anchor, jump_buffer);
    let rows_from_excerpt_start = if jump_anchor == excerpt_start {
        0
    } else {
        let excerpt_start_point = text::ToPoint::to_point(&excerpt_start, jump_buffer);
        jump_position.row.saturating_sub(excerpt_start_point.row)
    };

    let line_offset_from_top = (block_row_start.0 + height + rows_from_excerpt_start)
        .saturating_sub(editor_snapshot.scroll_anchor.scroll_position(&editor_snapshot.display_snapshot).y as u32);

    JumpData::MultiBufferPoint { anchor: jump_anchor, position: jump_position, line_offset_from_top }
}

/// Returns `(first row, header line)`: the header line of the block at the top edge and the first row of
/// the next header block below it.
pub(crate) fn sticky_header_neighbours(
    header_blocks: impl Iterator<Item = (u32, u32)>,
    scroll_y: ScrollOffset,
) -> (Option<u32>, Option<u32>) {
    let top_row = scroll_y as u32;
    let mut own_line = None;
    for (row, header_line) in header_blocks {
        if row > top_row {
            return (own_line, Some(row));
        }
        own_line = Some(header_line);
    }
    (own_line, None)
}

/// Where the one-line sticky header sits, from the editor's top. It stays on its own header line
/// until that reaches the top, pins there, and is pushed out by the next header block.
pub(crate) fn sticky_header_top(
    scroll_y: ScrollOffset,
    line_height: Pixels,
    own_line: Option<u32>,
    next_header_row: Option<u32>,
) -> Pixels {
    let mut rows = own_line.map_or(0., |line| (f64::from(line) - scroll_y).max(0.));
    if let Some(next) = next_header_row {
        rows = rows.min(f64::from(next) - scroll_y - 1.);
    }
    Pixels::from(rows * ScrollPixelOffset::from(line_height))
}

pub(crate) fn render_buffer_header(
    editor: &Entity<Editor>,
    for_excerpt: &ExcerptBoundaryInfo,
    is_folded: bool,
    is_selected: bool,
    block_rows: u32,
    jump_data: JumpData,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let buffer_id = for_excerpt.buffer_id();
    let header_hovered_state = window.use_keyed_state(("buffer-header-hovered", buffer_id.as_u64()), cx, |_, _| false);
    let header_hovered = *header_hovered_state.read(cx);
    let menu_handle = window
        .use_keyed_state(("buffer-header-menu", buffer_id.as_u64()), cx, |_, _| {
            PopoverMenuHandle::<ContextMenu>::default()
        })
        .read(cx)
        .clone();
    let editor_read = editor.read(cx);
    let multi_buffer = editor_read.buffer.read(cx);
    let is_read_only = editor_read.read_only(cx);
    let multibuffer_snapshot = multi_buffer.snapshot(cx);
    let buffer = for_excerpt.buffer(&multibuffer_snapshot);

    let file_status =
        multi_buffer.all_diff_hunks_expanded().then(|| editor_read.status_for_buffer_id(buffer_id, cx)).flatten();
    let diff_stat = multi_buffer
        .all_diff_hunks_expanded()
        .then(|| multibuffer_snapshot.diff_for_buffer_id(buffer_id))
        .flatten()
        .map(BufferDiffSnapshot::changed_row_counts)
        .filter(|(added, removed)| *added > 0 || *removed > 0);
    let indicator = multi_buffer.buffer(buffer_id).and_then(|buffer| {
        let buffer = buffer.read(cx);
        let indicator_color = match (buffer.has_conflict(), buffer.is_dirty()) {
            (true, _) => Some(Color::Warning),
            (_, true) => Some(Color::Accent),
            (false, false) => None,
        };
        indicator_color.map(|indicator_color| Indicator::dot().color(indicator_color))
    });

    let include_root =
        editor_read.project.as_ref().is_some_and(|project| project.read(cx).visible_worktrees(cx).count() > 1);
    let file = buffer.file();
    let can_open_excerpts = file.is_none_or(|file| file.can_open());
    let relative_path = buffer.resolve_file_path(include_root, cx);
    let (parent_path, filename) = if let Some(path) = &relative_path {
        if file.is_some() {
            let (dir, file_name) = path::split(path);
            (dir.map(ToOwned::to_owned), Some(file_name.to_owned()))
        } else {
            (None, Some(path.clone()))
        }
    } else {
        (None, None)
    };
    let focus_handle = editor_read.focus_handle(cx);
    let colors = theme::theme().colors();
    // Only on hover, so the header holding the cursor doesn't look different from the rest.
    // The menu button also stays while its menu is open, or the menu would go with it.
    let show_actions = header_hovered || menu_handle.is_deployed();
    let open_file_label = editor_read.addons.values().find_map(|addon| addon.open_file_label()).unwrap_or("Open File");

    let rule_color = if is_selected && is_folded && focus_handle.contains_focused(window, cx) {
        colors.border_focused
    } else {
        colors.editor_header_border
    };
    // Lines the file icon up with the code's text column.
    let rem_size = window.rem_size();
    let leading_width = (editor_read.gutter_dimensions.full_width()
        - BUFFER_HEADER_PADDING.to_pixels(rem_size)
        - rems_from_px(6_f32).to_pixels(rem_size))
    .max(Pixels::ZERO);

    let build_menu = {
        let editor = editor.clone();
        let file = buffer.file().cloned();
        let buffer_snapshot = buffer.clone();
        let focus_handle = focus_handle.clone();
        let open = (can_open_excerpts && relative_path.is_some()).then(|| (open_file_label, jump_data.clone()));
        Rc::new(move |window: &mut Window, cx: &mut App| {
            build_header_menu(
                &editor,
                file.clone(),
                buffer_snapshot.clone(),
                open.clone(),
                focus_handle.clone(),
                window,
                cx,
            )
        })
    };

    let toggle_fold = {
        let editor = editor.clone();
        let toggle_chevron_icon = Icon::new(FileIcons::get_chevron_icon(!is_folded));
        let button_size = rems_from_px(20_f32);

        div().hover(|style| style.bg(colors.element_selected)).rounded_xs().child(
            ButtonLike::new("toggle-buffer-fold")
                .style(ButtonStyle::Transparent)
                .height(button_size.into())
                .width(button_size)
                .child(toggle_chevron_icon)
                .tooltip(move |_window, cx| {
                    Tooltip::with_meta_in(
                        if is_folded { "Unfold Excerpt" } else { "Fold Excerpt" },
                        Some(&ToggleFold),
                        format!("{} to toggle all", text_for_keystroke(&Modifiers::alt(), "click", cx)),
                        &focus_handle,
                        cx,
                    )
                })
                .on_click(move |event, window, cx| {
                    editor.update(cx, |editor, cx| {
                        if event.modifiers().alt {
                            editor.toggle_fold_all(&ToggleFoldAll, window, cx);
                        } else if is_folded {
                            editor.unfold_buffer(buffer_id, cx);
                        } else {
                            editor.fold_buffer(buffer_id, cx);
                        }
                    });
                }),
        )
    };

    // A filled line with a rule on the block's last row. Opaque so a sticky header masks code under it
    // and the split divider stops at it.
    let header = v_flex()
        .id(("buffer-header", buffer_id.as_u64()))
        .on_hover(move |hovered, _window, cx| {
            header_hovered_state.update(cx, |state, cx| {
                if *state != *hovered {
                    *state = *hovered;
                    cx.notify();
                }
            });
        })
        .w_full()
        .h(block_rows as f32 * window.line_height())
        .justify_end()
        .bg(colors.editor_background)
        .border_b_1()
        .border_color(rule_color)
        .child(
            h_flex()
                .group("buffer-header-group")
                .w_full()
                .h(window.line_height())
                .pl(BUFFER_HEADER_PADDING)
                .pr_2()
                .bg(colors.editor_header_background)
                .child(
                    h_flex()
                        .flex_none()
                        .min_w(leading_width)
                        .gap_1p5()
                        .child(toggle_fold)
                        .children(
                            editor_read
                                .addons
                                .values()
                                .filter_map(|addon| {
                                    addon.render_buffer_header_controls(for_excerpt, buffer, window, cx)
                                })
                                .take(1),
                        )
                        .when(!is_read_only, |this| {
                            this.child(h_flex().size_3().justify_center().flex_shrink_0().children(indicator))
                        }),
                )
                .child(
                    h_flex()
                        .cursor_pointer()
                        .id("path_header_block")
                        .min_w_0()
                        .size_full()
                        .gap_1()
                        .justify_between()
                        .overflow_hidden()
                        .child(h_flex().min_w_0().flex_1().gap_0p5().overflow_hidden().map(|path_header| {
                            let filename =
                                filename.map_or_else(|| MultiBuffer::DEFAULT_TITLE.into(), SharedString::from);

                            let full_path = match parent_path.as_deref() {
                                Some(parent) if !parent.is_empty() => {
                                    format!("{}{}", parent, filename.as_str())
                                }
                                _ => filename.as_str().to_owned(),
                            };

                            path_header
                                .child(
                                    ButtonLike::new("filename-button")
                                        .child(if buffer.capability.editable() {
                                            let path = Path::new(filename.as_str());
                                            let icon = FileIcons::get_icon(path);
                                            Icon::new(icon).color(Color::Muted)
                                        } else {
                                            Icon::new(icons::FILE_LOCK).color(Color::Muted)
                                        })
                                        .child(
                                            Label::new(filename)
                                                .single_line()
                                                .color(file_status_label_color(file_status))
                                                .buffer_font()
                                                .when(file_status.is_some_and(FileStatus::is_deleted), |label| {
                                                    label.strikethrough()
                                                }),
                                        )
                                        .tooltip(move |_, cx| {
                                            Tooltip::with_meta(open_file_label, None, full_path.clone(), cx)
                                        })
                                        .on_click(window.listener_for(editor, {
                                            let jump_data = jump_data.clone();
                                            move |editor, e: &ClickEvent, window, cx| {
                                                editor.open_excerpts_common(
                                                    &jump_data,
                                                    e.modifiers().secondary(),
                                                    window,
                                                    cx,
                                                );
                                            }
                                        })),
                                )
                                .when_some(parent_path, |then, path| {
                                    then.child(Label::new(path).buffer_font().truncate_start().color(
                                        if file_status.is_some_and(FileStatus::is_deleted) {
                                            Color::Custom(colors.text_disabled)
                                        } else {
                                            Color::Custom(colors.text_muted)
                                        },
                                    ))
                                })
                                // Next to the name, where it gets read; at the far edge it went unnoticed.
                                .when_some(diff_stat, |this, (added, removed)| {
                                    let ui_font_size = font::ui_font_size(cx);
                                    this.child(div().flex_none().ml_1p5().child(WithRemSize::new(ui_font_size).child(
                                        DiffStat::new(
                                            ("buffer-header-diff-stat", buffer_id.as_u64()),
                                            added as usize,
                                            removed as usize,
                                        ),
                                    )))
                                })
                        }))
                        .child(h_flex().gap_2().when(show_actions, |this| {
                            let build_menu = Rc::clone(&build_menu);
                            this.child(
                                PopoverMenu::new(("buffer-header-menu", buffer_id.as_u64()))
                                    .with_handle(menu_handle)
                                    .trigger(
                                        IconButton::new("buffer-header-menu-button", icons::ELLIPSIS_VERTICAL)
                                            .icon_size(IconSize::Small)
                                            .icon_color(Color::Muted),
                                    )
                                    .anchor(gpui::Anchor::TopRight)
                                    .menu(move |window, cx| Some(build_menu(window, cx))),
                            )
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(window.listener_for(editor, {
                            let buffer_id = for_excerpt.buffer_id();
                            move |editor, e: &ClickEvent, window, cx| {
                                if e.modifiers().alt {
                                    editor.open_excerpts_common(&jump_data, e.modifiers().secondary(), window, cx);
                                    return;
                                }

                                if is_folded {
                                    editor.unfold_buffer(buffer_id, cx);
                                } else {
                                    editor.fold_buffer(buffer_id, cx);
                                }
                            }
                        })),
                ),
        );

    right_click_menu(("buffer-header-context-menu", buffer_id.as_u64()))
        .trigger(move |_, _, _| header)
        .menu(move |window, cx| build_menu(window, cx))
}

/// Shared by right click and the menu button: open | copy | reveal | whole-multibuffer view entries.
fn build_header_menu(
    editor: &Entity<Editor>,
    file: Option<Arc<dyn File>>,
    buffer_snapshot: BufferSnapshot,
    open: Option<(&'static str, JumpData)>,
    menu_context: FocusHandle,
    window: &mut Window,
    cx: &mut App,
) -> Entity<ContextMenu> {
    let editor = editor.clone();
    ContextMenu::build(window, cx, move |mut menu, window, cx| {
        menu = editor.update(cx, |editor, cx| {
            let mut menu = menu;
            for addon in editor.addons.values() {
                menu = addon.extend_buffer_header_context_menu(menu, &buffer_snapshot, window, cx);
            }
            menu
        });
        if let Some((label, jump_data)) = open {
            menu = menu.entry(
                label,
                None,
                window.handler_for(&editor, move |editor, window, cx| {
                    editor.open_excerpts_common(&jump_data, false, window, cx);
                }),
            );
        }

        let addon_reveal_entries = editor.update(cx, |editor, cx| {
            editor.addons.values().find_map(|addon| addon.buffer_header_reveal_entries(&buffer_snapshot, cx))
        });
        let shows_project_file_actions = addon_reveal_entries.is_none();
        if let Some(file) = file
            && let Some(project) = editor.read(cx).project()
            && let Some(worktree) = project.read(cx).worktree_for_id(file.worktree_id(cx), cx)
        {
            let worktree = worktree.read(cx);
            let relative_path = file.path();
            let entry_for_path = worktree.entry_for_path(relative_path);
            // An excluded file loads without a worktree entry but is still on disk.
            let abs_path = match entry_for_path {
                Some(entry) => Some(
                    entry
                        .canonical_path
                        .as_deref()
                        .map_or_else(|| worktree.absolutize(relative_path), Path::to_path_buf),
                ),
                None => {
                    matches!(file.disk_state(), DiskState::Present { .. }).then(|| worktree.absolutize(relative_path))
                }
            };
            let has_relative_path = worktree.root_entry().is_some_and(Entry::is_dir);

            let parent_abs_path = abs_path.as_ref().and_then(|abs_path| Some(abs_path.parent()?.to_path_buf()));
            let relative_path = has_relative_path.then_some(relative_path).map(ToOwned::to_owned);
            // A file at a revision is addressed by its repository path.
            let relative_path_label = if matches!(file.disk_state(), DiskState::Historic { .. }) {
                "Copy Repository-Relative Path"
            } else {
                "Copy Relative Path"
            };

            let visible_in_project_panel =
                shows_project_file_actions && relative_path.is_some() && worktree.is_visible();
            let reveal_in_project_panel = entry_for_path.filter(|_| visible_in_project_panel).map(|entry| entry.id);
            let parent_abs_path = parent_abs_path.filter(|_| shows_project_file_actions);
            let reveal_abs_path = abs_path.clone().filter(|_| shows_project_file_actions);
            menu = menu
                .group(|menu| {
                    menu.when_some(abs_path, |menu, abs_path| {
                        menu.entry(
                            "Copy Path",
                            Some(Box::new(CopyPath)),
                            window.handler_for(&editor, move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    abs_path.to_string_lossy().into_owned(),
                                ));
                            }),
                        )
                    })
                    .when_some(relative_path, |menu, relative_path| {
                        menu.entry(
                            relative_path_label,
                            Some(Box::new(CopyRelativePath)),
                            window.handler_for(&editor, move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(relative_path.display().to_owned()));
                            }),
                        )
                    })
                })
                .group(|menu| {
                    menu.extend(addon_reveal_entries.into_iter().flatten())
                        .when_some(reveal_in_project_panel, |menu, entry_id| {
                            menu.entry(
                                "Reveal In Project Panel",
                                Some(Box::new(RevealInProjectPanel)),
                                window.handler_for(&editor, move |editor, _, cx| {
                                    if let Some(project) = &mut editor.project {
                                        project.update(cx, |_, cx| {
                                            cx.emit(project::Event::RevealInProjectPanel(entry_id));
                                        });
                                    }
                                }),
                            )
                        })
                        .when_some(reveal_abs_path, |menu, abs_path| {
                            menu.entry(
                                utils::reveal_in_file_manager_label(),
                                Some(Box::new(RevealInFileManager)),
                                window.handler_for(&editor, move |editor, _, cx| {
                                    if let Some(project) = &editor.project {
                                        project.update(cx, |project, cx| project.reveal_path(&abs_path, cx));
                                    }
                                }),
                            )
                        })
                        .when_some(parent_abs_path, |menu, parent_abs_path| {
                            menu.entry(
                                "Open in Terminal",
                                Some(Box::new(OpenInTerminal)),
                                window.handler_for(&editor, move |_, window, cx| {
                                    window.dispatch_action(
                                        OpenTerminal { working_directory: parent_abs_path.clone() }.boxed_clone(),
                                        cx,
                                    );
                                }),
                            )
                        })
                });
        }

        // `None` unless the editor shows find-references results.
        let hides_tests = editor.read(cx).hides_test_references();
        menu.group(|menu| {
            menu.action("Fold All", Box::new(FoldAll))
                .action("Unfold All", Box::new(UnfoldAll))
                .when_some(hides_tests, |menu, hidden| {
                    menu.action(test_references_label(hidden), Box::new(ToggleTestReferences))
                })
        })
        .context(menu_context)
    })
}

fn file_status_label_color(file_status: Option<FileStatus>) -> Color {
    file_status.map_or(Color::Default, |status| {
        if status.is_conflicted() {
            Color::Conflict
        } else if status.is_modified() {
            Color::Modified
        } else if status.is_deleted() {
            Color::Disabled
        } else if status.is_created() {
            Color::Created
        } else {
            Color::Default
        }
    })
}

/// The header menu entry that toggles test references.
const fn test_references_label(hidden: bool) -> &'static str {
    if hidden { "Show Test References" } else { "Hide Test References" }
}

#[cfg(test)]
mod tests {
    use gpui::px;

    use super::*;

    #[test]
    fn references_label_names_the_next_state() {
        assert_eq!(test_references_label(false), "Hide Test References");
        assert_eq!(test_references_label(true), "Show Test References");
    }

    #[test]
    fn sticky_neighbours_split_at_the_top_row() {
        // Header blocks at rows 0 (one row) and 10..12 (header on 11).
        let blocks = [(0, 0), (10, 11)];
        assert_eq!(sticky_header_neighbours(blocks.into_iter(), 0.5), (Some(0), Some(10)));
        assert_eq!(sticky_header_neighbours(blocks.into_iter(), 10.2), (Some(11), None));
        // The own block has scrolled off.
        assert_eq!(sticky_header_neighbours([(10, 11)].into_iter(), 3.), (None, Some(10)));
        assert_eq!(sticky_header_neighbours([].into_iter(), 3.), (None, None));
    }

    #[test]
    fn sticky_top_follows_pins_and_is_pushed() {
        let line = px(20.);
        // Still on its own header line, one blank row below the top.
        assert_eq!(sticky_header_top(10., line, Some(11), None), px(20.));
        assert_eq!(sticky_header_top(10.5, line, Some(11), None), px(10.));
        // Pinned once that line reaches the top, and after its block scrolled off.
        assert_eq!(sticky_header_top(11.5, line, Some(11), None), px(0.));
        assert_eq!(sticky_header_top(30., line, None, Some(40)), px(0.));
        // Pushed out by the next header block: gone when that block reaches the top.
        assert_eq!(sticky_header_top(39.5, line, None, Some(40)), px(-10.));
        assert_eq!(sticky_header_top(40., line, None, Some(40)), px(-20.));
    }
}
