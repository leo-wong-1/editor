use std::any::Any;
use std::any::TypeId;
use std::ops::Range;
use std::sync::Arc;

use buffer_diff::BufferDiff;
use buffer_diff::BufferDiffSnapshot;
use buffer_diff::DiffHunkStatus;
use exception::Exception;
use gpui::AnyElement;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::Focusable;
use gpui::InteractiveElement as _;
use gpui::IntoElement as _;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::Render;
use gpui::RenderOnce;
use gpui::SharedString;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::WeakEntity;
use gpui::Window;
use gpui::canvas;
use gpui::div;
use language::Buffer;
use language::Capability;
use multi_buffer::Anchor;
use multi_buffer::BufferOffset;
use multi_buffer::ExcerptRange;
use multi_buffer::ExpandExcerptDirection;
use multi_buffer::MultiBuffer;
use multi_buffer::PathKey;
use project::Project;
use project::search::SearchQuery;
use rope::Point;
use rustc_hash::FxHashMap;
use sum_tree::Bias;
use text::BufferId;
use text::OffsetRangeExt as _;
use text::ToPoint as _;
use ui::ButtonCommon as _;
use ui::Clickable as _;
use ui::Color;
use ui::DiffStat;
use ui::IconButton;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::Toggleable as _;
use ui::Tooltip;
use ui::h_flex;
use workspace::ActivatePaneLeft;
use workspace::ActivatePaneRight;
use workspace::Item;
use workspace::Workspace;
use workspace::item::ItemBufferKind;
use workspace::item::ItemEvent;
use workspace::item::SaveOptions;
use workspace::item::TabContentParams;
use workspace::searchable::Direction;
use workspace::searchable::SearchEvent;
use workspace::searchable::SearchToken;
use workspace::searchable::SearchableItem;
use workspace::searchable::SearchableItemHandle;
use workspace::searchable::SeedQuery;

use crate::Autoscroll;
use crate::DefaultDiffHunkRenderer;
use crate::DiffHunkRenderer;
use crate::DisplayMap;
use crate::Editor;
use crate::EditorEvent;
use crate::display_map::Companion;
use crate::element::SplitSide;
use crate::scroll::ScrollAnchor;
use crate::scroll::ScrollOffset;
// lint: expect(module_cycle)
use crate::split_editor_view::SplitEditorState;
// lint: expect(module_cycle)
use crate::split_editor_view::SplitEditorView;

/// Minimum editor width, in columns, for a split diff; narrower diffs show unified.
const MINIMUM_SPLIT_DIFF_WIDTH: f32 = 100.0;

/// How to display diffs in the editor.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum DiffViewStyle {
    /// Show diffs in a single unified view.
    Unified,
    /// Show diffs in a split view.
    #[default]
    Split,
}

/// The diff style last picked in any diff view, shared by every diff view for the session.
struct GlobalDiffViewStyle(DiffViewStyle);

impl gpui::Global for GlobalDiffViewStyle {}

impl DiffViewStyle {
    pub fn global(cx: &App) -> DiffViewStyle {
        cx.try_global::<GlobalDiffViewStyle>().map_or_default(|style| style.0)
    }

    fn set_global(style: DiffViewStyle, cx: &mut App) {
        cx.set_global(GlobalDiffViewStyle(style));
    }
}

fn buffer_range_to_base_text_range(
    rhs_range: &Range<Point>,
    diff_snapshot: &BufferDiffSnapshot,
    rhs_buffer_snapshot: &text::BufferSnapshot,
) -> Range<Point> {
    let start =
        diff_snapshot.buffer_point_to_base_text_range(Point::new(rhs_range.start.row, 0), rhs_buffer_snapshot).start;
    let end = diff_snapshot.buffer_point_to_base_text_range(Point::new(rhs_range.end.row, 0), rhs_buffer_snapshot).end;
    let end_column = diff_snapshot.base_text().line_len(end.row);
    Point::new(start.row, 0)..Point::new(end.row, end_column)
}

#[allow(clippy::type_complexity)]
fn translate_lhs_selections_to_rhs(
    selections_by_buffer: &FxHashMap<BufferId, (Vec<Range<BufferOffset>>, Option<u32>)>,
    splittable: &SplittableEditor,
    cx: &App,
) -> FxHashMap<Entity<Buffer>, (Vec<Range<BufferOffset>>, Option<u32>)> {
    let Some(lhs) = &splittable.lhs else {
        return FxHashMap::default();
    };
    let lhs_snapshot = lhs.multibuffer.read(cx).snapshot(cx);

    #[allow(clippy::type_complexity)]
    let mut translated: FxHashMap<Entity<Buffer>, (Vec<Range<BufferOffset>>, Option<u32>)> = FxHashMap::default();

    for (lhs_buffer_id, (ranges, scroll_offset)) in selections_by_buffer {
        let Some(diff) = lhs_snapshot.diff_for_buffer_id(*lhs_buffer_id) else {
            continue;
        };
        let rhs_buffer_id = diff.buffer_id();

        let Some(rhs_buffer) = splittable.rhs_editor.read(cx).buffer().read(cx).buffer(rhs_buffer_id) else {
            continue;
        };

        let Some(diff) = splittable.rhs_editor.read(cx).buffer().read(cx).diff_for(rhs_buffer_id) else {
            continue;
        };

        let diff_snapshot = diff.read(cx).snapshot(cx);
        let rhs_buffer_snapshot = rhs_buffer.read(cx).snapshot();
        let base_text_buffer = diff.read(cx).base_text_buffer();
        let base_text_snapshot = base_text_buffer.read(cx).snapshot();

        let translated_ranges: Vec<Range<BufferOffset>> = ranges
            .iter()
            .map(|range| {
                let start_point = base_text_snapshot.offset_to_point(range.start.0);
                let end_point = base_text_snapshot.offset_to_point(range.end.0);

                let rhs_start = diff_snapshot.base_text_point_to_buffer_point(start_point, &rhs_buffer_snapshot);
                let rhs_end = diff_snapshot.base_text_point_to_buffer_point(end_point, &rhs_buffer_snapshot);

                BufferOffset(rhs_buffer_snapshot.point_to_offset(rhs_start))
                    ..BufferOffset(rhs_buffer_snapshot.point_to_offset(rhs_end))
            })
            .collect();

        translated.insert(rhs_buffer, (translated_ranges, *scroll_offset));
    }

    translated
}

struct SplitLhsDiffHunkRenderer {
    splittable: WeakEntity<SplittableEditor>,
}

impl DiffHunkRenderer for SplitLhsDiffHunkRenderer {
    fn render_hunk_controls(
        &self,
        row: u32,
        status: &DiffHunkStatus,
        hunk_range: Range<Anchor>,
        is_created_file: bool,
        line_height: Pixels,
        editor: &Entity<Editor>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let Some(splittable) = self.splittable.upgrade() else {
            return gpui::Empty.into_any_element();
        };
        let renderer = splittable.read(cx).rhs_editor.read(cx).diff_hunk_renderer();
        renderer.render_hunk_controls(row, status, hunk_range, is_created_file, line_height, editor, window, cx)
    }

    fn render_hunk_as_staged(&self, status: &DiffHunkStatus, cx: &App) -> bool {
        let Some(splittable) = self.splittable.upgrade() else {
            return false;
        };
        let renderer = splittable.read(cx).rhs_editor.read(cx).diff_hunk_renderer();
        renderer.render_hunk_as_staged(status, cx)
    }
}

#[derive(Clone, PartialEq, Eq, Default)]
struct ToggleSplitDiff;
gpui::action!(editor, ToggleSplitDiff);

/// Unified/split diff view toggle buttons, shared by the toolbars of every
/// diff view (project diff, branch diff, solo diff) so they can't drift apart.
#[derive(gpui::IntoElement)]
pub struct DiffStyleControls {
    splittable_editor: Entity<SplittableEditor>,
}

impl DiffStyleControls {
    pub const fn new(splittable_editor: Entity<SplittableEditor>) -> Self {
        Self { splittable_editor }
    }

    fn set_diff_view_style(
        splittable_editor: &Entity<SplittableEditor>,
        diff_view_style: DiffViewStyle,
        window: &mut Window,
        cx: &mut App,
    ) {
        DiffViewStyle::set_global(diff_view_style, cx);

        splittable_editor.update(cx, |editor, cx| {
            if editor.diff_view_style() != diff_view_style {
                editor.toggle_split(&ToggleSplitDiff, window, cx);
            }
        });
    }
}

/// Shows what the diff shows (style controls, file count, changed lines); actions belong to the item's
/// own toolbar on the right.
#[derive(Default)]
pub struct DiffStyleToolbar {
    splittable_editor: Option<WeakEntity<SplittableEditor>>,
    /// The editor, and its multibuffer so the counts follow files loading in.
    subscriptions: Option<[Subscription; 2]>,
}

fn files_label(count: usize) -> String {
    if count == 1 { "1 file".to_owned() } else { format!("{count} files") }
}

impl EventEmitter<workspace::ToolbarItemEvent> for DiffStyleToolbar {}

impl workspace::ToolbarItemView for DiffStyleToolbar {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn workspace::ItemHandle>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> workspace::ToolbarItemLocation {
        let splittable_editor = active_pane_item
            .and_then(|item| item.act_as_type(TypeId::of::<SplittableEditor>(), cx))
            .and_then(|entity| entity.downcast::<SplittableEditor>().ok());
        self.subscriptions = splittable_editor.as_ref().map(|editor| {
            let multibuffer = editor.read(cx).rhs_multibuffer.clone();
            [cx.observe(editor, |_, _, cx| cx.notify()), cx.observe(&multibuffer, |_, _, cx| cx.notify())]
        });
        self.splittable_editor = splittable_editor.as_ref().map(Entity::downgrade);
        cx.notify();
        if splittable_editor.is_some() {
            workspace::ToolbarItemLocation::PrimaryLeft
        } else {
            workspace::ToolbarItemLocation::Hidden
        }
    }
}

impl Render for DiffStyleToolbar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let splittable_editor = self.splittable_editor.as_ref().and_then(WeakEntity::upgrade);
        let stat = splittable_editor.as_ref().and_then(|editor| {
            let snapshot = editor.read(cx).rhs_multibuffer.read(cx).snapshot(cx);
            let files = snapshot.all_buffer_ids().count();
            (files > 0).then(|| (files, snapshot.total_changed_lines()))
        });
        h_flex().pl_0p5().gap_1().children(splittable_editor.map(DiffStyleControls::new)).when_some(
            stat,
            |this, (files, (additions, deletions))| {
                this.child(
                    h_flex()
                        .pl_2()
                        .gap_2()
                        .child(Label::new(files_label(files)).size(LabelSize::Small).color(Color::Muted))
                        .child(DiffStat::new("diff-stat", additions as usize, deletions as usize)),
                )
            },
        )
    }
}

impl RenderOnce for DiffStyleControls {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl gpui::IntoElement {
        let editor = self.splittable_editor.read(cx);
        let diff_view_style = editor.diff_view_style();
        let is_split_set = diff_view_style == DiffViewStyle::Split;
        let is_split_pending = is_split_set && !editor.is_split();
        let min_columns = MINIMUM_SPLIT_DIFF_WIDTH as u32;

        let split_icon = if is_split_pending { icons::DIFF_SPLIT_AUTO } else { icons::DIFF_SPLIT };

        h_flex()
            .gap_1()
            .child(
                IconButton::new("diff-style-unified", icons::DIFF_UNIFIED)
                    .shape(ui::IconButtonShape::Square)
                    .toggle_state(diff_view_style == DiffViewStyle::Unified)
                    .tooltip(Tooltip::text("Unified"))
                    .on_click({
                        let splittable_editor = self.splittable_editor.clone();
                        move |_, window, cx| {
                            Self::set_diff_view_style(&splittable_editor, DiffViewStyle::Unified, window, cx);
                        }
                    }),
            )
            .child(
                IconButton::new("diff-style-split", split_icon)
                    .shape(ui::IconButtonShape::Square)
                    .toggle_state(is_split_set)
                    .tooltip(move |_, cx| {
                        let message = if is_split_pending {
                            format!("Split when wider than {min_columns} columns").into()
                        } else {
                            SharedString::from("Split")
                        };
                        Tooltip::simple(message, cx)
                    })
                    .on_click({
                        let splittable_editor = self.splittable_editor.clone();
                        move |_, window, cx| {
                            Self::set_diff_view_style(&splittable_editor, DiffViewStyle::Split, window, cx);
                        }
                    }),
            )
    }
}

pub struct SplittableEditor {
    rhs_multibuffer: Entity<MultiBuffer>,
    rhs_editor: Entity<Editor>,
    lhs: Option<LhsEditor>,
    workspace: WeakEntity<Workspace>,
    // lint: expect(module_cycle)
    split_state: Entity<SplitEditorState>,
    searched_side: Option<SplitSide>,
    /// Read-only views keep the search bar docked in the toolbar row.
    search_docked: bool,
    /// The preferred diff style.
    diff_view_style: DiffViewStyle,
    /// True when the current width is below the minimum threshold for split
    /// mode, regardless of the current diff view style setting.
    too_narrow_for_split: bool,
    last_width: Option<Pixels>,
    // Held, not detached: a global rarely changes, so a detached observer would outlive closed views
    _diff_view_style_subscription: Subscription,
}

/// Whether a search on `searched` has to move when `focused` takes focus.
fn search_retarget(searched: Option<SplitSide>, focused: SplitSide) -> bool {
    searched.is_some_and(|searched| searched != focused)
}

struct LhsEditor {
    multibuffer: Entity<MultiBuffer>,
    editor: Entity<Editor>,
    was_last_focused: bool,
    _subscriptions: Vec<Subscription>,
}

impl SplittableEditor {
    pub const fn rhs_editor(&self) -> &Entity<Editor> {
        &self.rhs_editor
    }

    pub(crate) fn lhs_editor(&self) -> Option<&Entity<Editor>> {
        self.lhs.as_ref().map(|s| &s.editor)
    }

    /// In split style, anchors on the side with no spacer above the excerpt, since spacer heights change once
    /// soft wrap settles.
    pub fn scroll_to_path(&self, path: &PathKey, window: &mut Window, cx: &mut App) {
        let target = std::iter::once(&self.rhs_editor)
            .chain(self.lhs_editor())
            .filter_map(|editor| {
                let anchor = editor.read(cx).buffer().read(cx).location_for_path(path, cx)?;
                let rows_above = editor.update(cx, |editor, cx| editor.display_snapshot(cx).block_rows_above(anchor));
                Some((editor, anchor, rows_above))
            })
            .min_by_key(|(_, _, rows_above)| *rows_above);
        if let Some((editor, anchor, rows_above)) = target {
            let offset = gpui::point(0., -ScrollOffset::from(rows_above));
            editor.update(cx, |editor, cx| editor.set_scroll_anchor(ScrollAnchor { offset, anchor }, window, cx));
        }
    }

    pub const fn diff_view_style(&self) -> DiffViewStyle {
        self.diff_view_style
    }

    const fn is_split(&self) -> bool {
        self.lhs.is_some()
    }

    pub const fn set_search_docked(&mut self, docked: bool) {
        self.search_docked = docked;
    }

    pub fn set_diff_hunk_renderer(&self, renderer: Option<Arc<dyn DiffHunkRenderer>>, cx: &mut Context<Self>) {
        self.rhs_editor.update(cx, |editor, cx| {
            editor.set_diff_hunk_renderer(renderer, cx);
        });
    }

    const fn focused_side(&self) -> SplitSide {
        if let Some(lhs) = &self.lhs
            && lhs.was_last_focused
        {
            SplitSide::Left
        } else {
            SplitSide::Right
        }
    }

    /// The buffer under the focused side's cursor, as its right-side buffer:
    /// the left side shows base text buffers, which have no file.
    pub fn active_rhs_buffer(&self, cx: &App) -> Option<Entity<Buffer>> {
        let buffer = self.focused_editor().read(cx).active_buffer(cx)?;
        let Some(lhs) = self.lhs.as_ref().filter(|lhs| lhs.was_last_focused) else {
            return Some(buffer);
        };
        let lhs_snapshot = lhs.multibuffer.read(cx).snapshot(cx);
        let rhs_buffer_id = lhs_snapshot.diff_for_buffer_id(buffer.read(cx).buffer_id())?.buffer_id();
        self.rhs_multibuffer.read(cx).buffer(rhs_buffer_id)
    }

    pub const fn focused_editor(&self) -> &Entity<Editor> {
        if let Some(lhs) = &self.lhs
            && lhs.was_last_focused
        {
            &lhs.editor
        } else {
            &self.rhs_editor
        }
    }

    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    pub fn new(
        style: DiffViewStyle,
        rhs_multibuffer: Entity<MultiBuffer>,
        project: Entity<Project>,
        workspace: Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let rhs_editor = cx.new(|cx| {
            let mut editor = Editor::for_multibuffer(rhs_multibuffer.clone(), Some(project.clone()), window, cx);
            editor.set_expand_all_diff_hunks(cx);
            editor.disable_runnables();
            editor.disable_inline_diagnostics();
            editor.set_minimap_visibility(crate::MinimapVisibility::Disabled, window, cx);
            editor.set_diff_hunk_renderer(Some(Arc::new(DefaultDiffHunkRenderer)), cx);
            editor
        });
        // TODO(split-diff) we might want to tag editor events with whether they came from rhs/lhs
        cx.subscribe(&rhs_editor, |this, _, event: &EditorEvent, cx| match event {
            EditorEvent::ExpandExcerptsRequested { excerpt_anchors, lines, direction } => {
                this.expand_excerpts(excerpt_anchors.iter().copied(), *lines, *direction, cx);
            }
            // lint: expect(wildcard_match) only some variants matter here
            _ => cx.emit(event.clone()),
        })
        .detach();
        cx.subscribe(&rhs_editor, |this, _, event: &SearchEvent, cx| {
            if this.searched_side.is_none() || this.searched_side == Some(SplitSide::Right) {
                cx.emit(event.clone());
            }
        })
        .detach();
        let diff_view_style_subscription = cx.observe_global_in::<GlobalDiffViewStyle>(window, |this, window, cx| {
            let diff_view_style = DiffViewStyle::global(cx);
            if this.diff_view_style() != diff_view_style {
                this.toggle_split(&ToggleSplitDiff, window, cx);
                cx.notify();
            }
        });

        let this = cx.weak_entity();
        window.defer(cx, {
            let workspace = workspace.downgrade();
            let rhs_editor = rhs_editor.downgrade();
            move |window, cx| {
                workspace
                    .update(cx, |workspace, cx| {
                        rhs_editor
                            .update(cx, |editor, cx| {
                                editor.added_to_workspace(workspace, window, cx);
                            })
                            .ok();
                    })
                    .ok();
                if style == DiffViewStyle::Split {
                    this.update(cx, |this, cx| {
                        this.split(window, cx);
                    })
                    .ok();
                }
            }
        });
        // lint: expect(module_cycle)
        let split_state = cx.new(|cx| SplitEditorState::new(cx));
        Self {
            diff_view_style: style,
            rhs_editor,
            rhs_multibuffer,
            lhs: None,
            workspace: workspace.downgrade(),
            split_state,
            searched_side: None,
            search_docked: false,
            too_narrow_for_split: false,
            last_width: None,
            _diff_view_style_subscription: diff_view_style_subscription,
        }
    }

    pub fn split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lhs.is_some() {
            return;
        }
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let project = workspace.read(cx).project().clone();
        let all_paths = self.diff_paths(cx);
        if all_paths.is_empty() && !self.rhs_multibuffer.read(cx).is_empty() {
            return;
        }

        let rhs_has_headers = self.rhs_multibuffer.read(cx).snapshot(cx).show_headers();
        let lhs_multibuffer = cx.new(|cx| {
            let mut multibuffer = if rhs_has_headers {
                MultiBuffer::new(Capability::ReadOnly)
            } else {
                MultiBuffer::without_headers(Capability::ReadOnly)
            };
            multibuffer.set_all_diff_hunks_expanded(cx);
            multibuffer
        });

        let splittable = cx.weak_entity();
        let rhs_editor = self.rhs_editor.downgrade();
        let lhs_editor = cx.new(|cx| {
            let mut editor = Editor::for_multibuffer(lhs_multibuffer.clone(), Some(project.clone()), window, cx);
            editor.set_number_deleted_lines(true, cx);
            editor.set_delegate_expand_excerpts(true);
            editor.set_diff_hunk_renderer(
                Some(Arc::new(SplitLhsDiffHunkRenderer { splittable: splittable.clone() })),
                cx,
            );
            editor.set_diff_hunk_action_target(Some(rhs_editor));
            editor.set_delegate_open_excerpts(true);
            editor.disable_lsp_data();
            editor.disable_runnables();
            editor.disable_diagnostics(cx);
            editor.set_minimap_visibility(crate::MinimapVisibility::Disabled, window, cx);
            editor
        });

        let mut subscriptions =
            vec![cx.subscribe_in(&lhs_editor, window, |this, _, event: &EditorEvent, window, cx| match event {
                EditorEvent::ExpandExcerptsRequested { excerpt_anchors, lines, direction } => {
                    if let Some(lhs) = &this.lhs {
                        let rhs_snapshot = this.rhs_multibuffer.read(cx).snapshot(cx);
                        let lhs_snapshot = lhs.multibuffer.read(cx).snapshot(cx);
                        let rhs_anchors = excerpt_anchors
                            .iter()
                            .filter_map(|anchor| {
                                let (anchor, lhs_buffer) = lhs_snapshot.anchor_to_buffer_anchor(*anchor)?;
                                let diff = lhs_snapshot.diff_for_buffer_id(anchor.buffer_id)?;
                                let rhs_buffer_id = diff.buffer_id();
                                let rhs_buffer = rhs_snapshot.buffer_for_id(rhs_buffer_id)?;
                                let rhs_point =
                                    diff.base_text_point_to_buffer_point(anchor.to_point(lhs_buffer), rhs_buffer);
                                rhs_snapshot.anchor_in_excerpt(rhs_buffer.anchor_before(rhs_point))
                            })
                            .collect::<Vec<_>>();
                        this.expand_excerpts(rhs_anchors.into_iter(), *lines, *direction, cx);
                    }
                }

                EditorEvent::BufferFoldToggled { .. } => {
                    this.rhs_editor.update(cx, |editor, cx| {
                        editor.inlay_hint_visibility_changed(cx);
                    });
                    cx.emit(event.clone());
                }
                EditorEvent::OpenExcerptsRequested { selections_by_buffer, split } => {
                    if this.lhs.is_some() {
                        let translated = translate_lhs_selections_to_rhs(selections_by_buffer, this, cx);
                        if !translated.is_empty() {
                            let workspace = this.workspace.clone();
                            let split = *split;
                            // The left side runs no language features: the right side's serve the file.
                            let semantics_provider = this.rhs_editor.read(cx).semantics_provider();
                            Editor::open_buffers_in_workspace(
                                workspace,
                                translated,
                                split,
                                semantics_provider,
                                window,
                                cx,
                            );
                        }
                    }
                }
                // lint: expect(wildcard_match) only some variants matter here
                _ => cx.emit(event.clone()),
            })];

        subscriptions.push(cx.subscribe(&lhs_editor, |this, _, event: &SearchEvent, cx| {
            if this.searched_side == Some(SplitSide::Left) {
                cx.emit(event.clone());
            }
        }));

        let lhs_focus_handle = lhs_editor.read(cx).focus_handle(cx);
        subscriptions.push(cx.on_focus_in(&lhs_focus_handle, window, |this, window, cx| {
            this.side_focused(SplitSide::Left, window, cx);
        }));

        let rhs_focus_handle = self.rhs_editor.read(cx).focus_handle(cx);
        subscriptions.push(cx.on_focus_in(&rhs_focus_handle, window, |this, window, cx| {
            this.side_focused(SplitSide::Right, window, cx);
        }));

        let rhs_display_map = self.rhs_editor.read(cx).display_map.clone();
        let lhs_display_map = lhs_editor.read(cx).display_map.clone();
        let rhs_display_map_id = rhs_display_map.entity_id();
        let companion = cx.new(|_| Companion::new(rhs_display_map_id));
        let lhs = LhsEditor {
            editor: lhs_editor,
            multibuffer: lhs_multibuffer,
            was_last_focused: false,
            _subscriptions: subscriptions,
        };

        self.rhs_editor.update(cx, |editor, cx| {
            editor.set_delegate_expand_excerpts(true);
            editor.buffer().update(cx, |rhs_multibuffer, cx| {
                rhs_multibuffer.set_show_deleted_hunks(false, cx);
                rhs_multibuffer.set_use_extended_diff_range(true, cx);
            });
        });

        self.lhs = Some(lhs);

        self.sync_lhs_for_paths(all_paths, cx);

        rhs_display_map.update(cx, |dm, cx| {
            dm.set_companion(Some((lhs_display_map, companion.clone())), cx);
        });
        self.rhs_editor.update(cx, |editor, cx| {
            editor.inlay_hint_visibility_changed(cx);
        });

        let lhs = self.lhs.as_ref().expect("lhs was just set");

        let shared_scroll_anchor = self.rhs_editor.read(cx).scroll_manager.scroll_anchor_entity();
        lhs.editor.update(cx, |editor, _cx| {
            editor.scroll_manager.set_shared_scroll_anchor(shared_scroll_anchor);
        });

        let this = cx.entity().downgrade();
        self.rhs_editor.update(cx, |editor, _cx| {
            let this = this.clone();
            editor.set_on_local_selections_changed(Some(Box::new(move |cursor_position, window, cx| {
                let this = this.clone();
                window.defer(cx, move |window, cx| {
                    this.update(cx, |this, cx| {
                        this.sync_cursor_to_other_side(true, cursor_position, window, cx);
                    })
                    .ok();
                });
            })));
        });
        lhs.editor.update(cx, |editor, _cx| {
            let this = this.clone();
            editor.set_on_local_selections_changed(Some(Box::new(move |cursor_position, window, cx| {
                let this = this.clone();
                window.defer(cx, move |window, cx| {
                    this.update(cx, |this, cx| {
                        this.sync_cursor_to_other_side(false, cursor_position, window, cx);
                    })
                    .ok();
                });
            })));
        });

        // Copy soft wrap state from rhs (source of truth) to lhs
        let rhs_soft_wrap_override = self.rhs_editor.read(cx).soft_wrap_mode_override;
        lhs.editor.update(cx, |editor, cx| {
            editor.soft_wrap_mode_override = rhs_soft_wrap_override;
            cx.notify();
        });

        cx.notify();
    }

    fn diff_paths(&self, cx: &App) -> Vec<(PathKey, Entity<BufferDiff>)> {
        let rhs_multibuffer = self.rhs_multibuffer.read(cx);
        let rhs_multibuffer_snapshot = rhs_multibuffer.snapshot(cx);
        rhs_multibuffer_snapshot
            .buffers_with_paths()
            .filter_map(|(buffer, path)| {
                let diff = rhs_multibuffer.diff_for(buffer.buffer_id())?;
                Some((path.clone(), diff))
            })
            .collect()
    }

    fn activate_pane_left(&mut self, _: &ActivatePaneLeft, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(lhs) = &self.lhs {
            if lhs.was_last_focused {
                cx.propagate();
            } else {
                lhs.editor.read(cx).focus_handle(cx).focus(window, cx);
                lhs.editor.update(cx, |editor, cx| {
                    editor.request_autoscroll(Autoscroll::fit(), cx);
                });
            }
        } else {
            cx.propagate();
        }
    }

    fn activate_pane_right(&mut self, _: &ActivatePaneRight, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(lhs) = &self.lhs {
            if lhs.was_last_focused {
                self.rhs_editor.read(cx).focus_handle(cx).focus(window, cx);
                self.rhs_editor.update(cx, |editor, cx| {
                    editor.request_autoscroll(Autoscroll::fit(), cx);
                });
            } else {
                cx.propagate();
            }
        } else {
            cx.propagate();
        }
    }

    fn sync_cursor_to_other_side(
        &self,
        from_rhs: bool,
        source_point: Point,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(lhs) = &self.lhs else {
            return;
        };

        let (source_editor, target_editor) =
            if from_rhs { (&self.rhs_editor, &lhs.editor) } else { (&lhs.editor, &self.rhs_editor) };

        let source_snapshot = source_editor.update(cx, |editor, cx| editor.snapshot(cx));
        let target_snapshot = target_editor.update(cx, |editor, cx| editor.snapshot(cx));

        let display_point = source_snapshot.display_snapshot.point_to_display_point(source_point, Bias::Right);
        let display_point = target_snapshot.clip_point(display_point, Bias::Right);
        let target_point = target_snapshot.display_point_to_point(display_point, Bias::Right);

        target_editor.update(cx, |editor, cx| {
            editor.set_suppress_selection_callback(true);
            editor.change_selections(crate::SelectionEffects::no_scroll(), window, cx, |s| {
                s.select_ranges([target_point..target_point]);
            });
            editor.set_suppress_selection_callback(false);
        });
    }

    fn toggle_split(&mut self, _: &ToggleSplitDiff, window: &mut Window, cx: &mut Context<Self>) {
        match self.diff_view_style {
            DiffViewStyle::Unified => {
                self.diff_view_style = DiffViewStyle::Split;
                if !self.too_narrow_for_split {
                    self.split(window, cx);
                }
            }
            DiffViewStyle::Split => {
                self.diff_view_style = DiffViewStyle::Unified;
                if self.is_split() {
                    self.unsplit(window, cx);
                }
            }
        }
    }

    fn unsplit(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(lhs) = self.lhs.take() else {
            return;
        };
        // A search on the side going away moves to the one that stays.
        if self.searched_side == Some(SplitSide::Left) {
            self.searched_side = Some(SplitSide::Right);
            cx.emit(SearchEvent::MatchesInvalidated);
        }

        // Detach the stale lhs editor from the shared scroll anchor while the split companion still exists,
        // so its anchor can be converted to lhs native before rhs tears down split specific state.
        lhs.editor.update(cx, |editor, cx| {
            let lhs_snapshot = editor.display_map.update(cx, DisplayMap::snapshot);
            editor.scroll_manager.unshare_scroll_anchor(&lhs_snapshot, cx);
            editor.set_on_local_selections_changed(None);
        });

        self.rhs_editor.update(cx, |rhs, cx| {
            let rhs_snapshot = rhs.display_map.update(cx, DisplayMap::snapshot);
            let native_anchor = rhs.scroll_manager.native_anchor(&rhs_snapshot, cx);
            let rhs_display_map_id = rhs_snapshot.display_map_id;
            rhs.scroll_manager.scroll_anchor_entity().update(cx, |shared, _| {
                shared.scroll_anchor = native_anchor;
                shared.display_map_id = Some(rhs_display_map_id);
            });

            rhs.set_on_local_selections_changed(None);
            rhs.set_delegate_expand_excerpts(false);
            rhs.buffer().update(cx, |buffer, cx| {
                buffer.set_show_deleted_hunks(true, cx);
                buffer.set_use_extended_diff_range(false, cx);
            });
            rhs.display_map.update(cx, |dm, cx| {
                dm.set_companion(None, cx);
            });
            rhs.inlay_hint_visibility_changed(cx);
        });
        cx.notify();
    }

    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    pub fn update_excerpts_for_path(
        &mut self,
        path: PathKey,
        buffer: Entity<Buffer>,
        ranges: impl IntoIterator<Item = Range<Point>> + Clone,
        context_line_count: u32,
        diff: Entity<BufferDiff>,
        cx: &mut Context<Self>,
    ) -> bool {
        let has_ranges = ranges.clone().into_iter().next().is_some();
        if self.lhs.is_none() {
            return self.rhs_multibuffer.update(cx, |rhs_multibuffer, cx| {
                let added_a_new_excerpt =
                    rhs_multibuffer.update_excerpts_for_path(&path, buffer.clone(), ranges, context_line_count, cx);
                if has_ranges
                    && rhs_multibuffer
                        .diff_for(buffer.read(cx).buffer_id())
                        .is_none_or(|old_diff| old_diff.entity_id() != diff.entity_id())
                {
                    rhs_multibuffer.add_diff(diff, cx);
                }
                added_a_new_excerpt
            });
        }

        let result = self.rhs_multibuffer.update(cx, |rhs_multibuffer, cx| {
            let added_a_new_excerpt =
                rhs_multibuffer.update_excerpts_for_path(&path, buffer.clone(), ranges, context_line_count, cx);
            if has_ranges
                && rhs_multibuffer
                    .diff_for(buffer.read(cx).buffer_id())
                    .is_none_or(|old_diff| old_diff.entity_id() != diff.entity_id())
            {
                rhs_multibuffer.add_diff(diff.clone(), cx);
            }
            added_a_new_excerpt
        });

        self.sync_lhs_for_paths(vec![(path, diff)], cx);
        result
    }

    fn expand_excerpts(
        &self,
        excerpt_anchors: impl Iterator<Item = Anchor> + Clone,
        lines: u32,
        direction: ExpandExcerptDirection,
        cx: &mut Context<Self>,
    ) {
        if self.lhs.is_none() {
            self.rhs_multibuffer.update(cx, |rhs_multibuffer, cx| {
                rhs_multibuffer.expand_excerpts(excerpt_anchors, lines, direction, cx);
            });
            return;
        }

        let paths: Vec<_> = self.rhs_multibuffer.update(cx, |rhs_multibuffer, cx| {
            let snapshot = rhs_multibuffer.snapshot(cx);
            let paths = excerpt_anchors
                .clone()
                .filter_map(|anchor| {
                    let (anchor, _) = snapshot.anchor_to_buffer_anchor(anchor)?;
                    let path = snapshot.path_for_buffer(anchor.buffer_id)?;
                    let diff = rhs_multibuffer.diff_for(anchor.buffer_id)?;
                    Some((path.clone(), diff))
                })
                .collect::<FxHashMap<_, _>>()
                .into_iter()
                .collect();
            rhs_multibuffer.expand_excerpts(excerpt_anchors, lines, direction, cx);
            paths
        });

        self.sync_lhs_for_paths(paths, cx);
    }

    pub fn remove_excerpts_for_path(&mut self, path: &PathKey, cx: &mut Context<Self>) {
        self.rhs_multibuffer.update(cx, |rhs_multibuffer, cx| {
            rhs_multibuffer.remove_excerpts(path, cx);
        });

        if let Some(lhs) = &self.lhs {
            lhs.multibuffer.update(cx, |lhs_multibuffer, cx| {
                lhs_multibuffer.remove_excerpts(path, cx);
            });
        }
    }

    /// An open search follows focus: it moves to the side that was just focused.
    fn side_focused(&mut self, side: SplitSide, window: &mut Window, cx: &mut Context<Self>) {
        let Some(lhs) = &mut self.lhs else { return };
        let left = side == SplitSide::Left;
        if lhs.was_last_focused == left {
            return;
        }
        lhs.was_last_focused = left;
        cx.notify();
        if search_retarget(self.searched_side, side) {
            self.searched_side = Some(side);
            let stale = if left { self.rhs_editor.clone() } else { lhs.editor.clone() };
            stale.update(cx, |editor, cx| editor.clear_matches(window, cx));
            cx.emit(SearchEvent::MatchesInvalidated);
        }
    }

    const fn search_token(&self) -> SearchToken {
        SearchToken::new(self.focused_side() as u64)
    }

    fn editor_for_token(&self, token: SearchToken) -> Option<&Entity<Editor>> {
        if token.value() == SplitSide::Left as u64 {
            return self.lhs.as_ref().map(|lhs| &lhs.editor);
        }
        Some(&self.rhs_editor)
    }

    fn sync_lhs_for_paths(&self, paths: Vec<(PathKey, Entity<BufferDiff>)>, cx: &mut Context<Self>) {
        let Some(lhs) = &self.lhs else { return };

        self.rhs_multibuffer.update(cx, |rhs_multibuffer, cx| {
            for (path, diff) in paths {
                let main_buffer_id = diff.read(cx).buffer_id;
                let Some(main_buffer) = rhs_multibuffer.buffer(diff.read(cx).buffer_id) else {
                    lhs.multibuffer.update(cx, |lhs_multibuffer, lhs_cx| {
                        lhs_multibuffer.remove_excerpts(&path, lhs_cx);
                    });
                    continue;
                };
                let main_buffer_snapshot = main_buffer.read(cx).snapshot();

                let base_text_buffer = diff.read(cx).base_text_buffer().clone();
                let diff_snapshot = diff.read(cx).snapshot(cx);
                let base_text_buffer_snapshot = base_text_buffer.read(cx).snapshot();

                let mut paired_ranges: Vec<(Range<Point>, ExcerptRange<text::Anchor>)> = Vec::new();

                let mut have_excerpt = false;
                let mut did_merge = false;
                let rhs_multibuffer_snapshot = rhs_multibuffer.snapshot(cx);
                for info in rhs_multibuffer_snapshot.excerpts_for_buffer(main_buffer_id) {
                    have_excerpt = true;
                    let rhs_context = info.context.to_point(&main_buffer_snapshot);
                    let lhs_context =
                        buffer_range_to_base_text_range(&rhs_context, &diff_snapshot, &main_buffer_snapshot);

                    if let Some((prev_lhs_context, prev_rhs_range)) = paired_ranges.last_mut()
                        && prev_lhs_context.end >= lhs_context.start
                    {
                        did_merge = true;
                        prev_lhs_context.end = lhs_context.end;
                        prev_rhs_range.context.end = info.context.end;
                        continue;
                    }

                    paired_ranges.push((lhs_context, info));
                }

                let (lhs_ranges, rhs_ranges): (Vec<_>, Vec<_>) = paired_ranges.into_iter().unzip();
                let lhs_ranges = lhs_ranges
                    .into_iter()
                    .map(|range| ExcerptRange::new(base_text_buffer_snapshot.anchor_range_outside(range)))
                    .collect::<Vec<_>>();

                lhs.multibuffer.update(cx, |lhs_multibuffer, lhs_cx| {
                    lhs_multibuffer.update_path_excerpts(
                        &path,
                        base_text_buffer,
                        &base_text_buffer_snapshot,
                        &lhs_ranges,
                        lhs_cx,
                    );
                    if have_excerpt
                        && lhs_multibuffer
                            .diff_for(base_text_buffer_snapshot.buffer_id())
                            .is_none_or(|old_diff| old_diff.entity_id() != diff.entity_id())
                    {
                        lhs_multibuffer.add_inverted_diff(diff.clone(), main_buffer.clone(), lhs_cx);
                    }
                });

                if did_merge {
                    rhs_multibuffer.update_path_excerpts(&path, main_buffer, &main_buffer_snapshot, &rhs_ranges, cx);
                }
            }
        });
    }

    fn width_changed(&mut self, width: Pixels, window: &mut Window, cx: &mut Context<Self>) {
        self.last_width = Some(width);

        let min_ems = MINIMUM_SPLIT_DIFF_WIDTH;

        let style = self.rhs_editor.read(cx).create_style(cx);
        let font_id = window.text_system().resolve_font(&style.text.font());
        let font_size = style.text.font_size.to_pixels(window.rem_size());
        let em_advance = window.text_system().em_advance(font_id, font_size);
        let min_width = em_advance * min_ems;
        let is_split = self.lhs.is_some();

        self.too_narrow_for_split = min_ems > 0.0 && width < min_width;

        match self.diff_view_style {
            DiffViewStyle::Unified => {}
            DiffViewStyle::Split => {
                if self.too_narrow_for_split && is_split {
                    self.unsplit(window, cx);
                } else if !self.too_narrow_for_split && !is_split {
                    self.split(window, cx);
                }
            }
        }
    }
}

impl Item for SplittableEditor {
    type Event = EditorEvent;

    fn tab_content_text(&self, detail: usize, cx: &App) -> SharedString {
        self.rhs_editor.read(cx).tab_content_text(detail, cx)
    }

    fn tab_tooltip_text(&self, cx: &App) -> Option<SharedString> {
        self.rhs_editor.read(cx).tab_tooltip_text(cx)
    }

    fn tab_icon(&self, window: &Window, cx: &App) -> Option<ui::Icon> {
        self.rhs_editor.read(cx).tab_icon(window, cx)
    }

    fn tab_content(&self, params: TabContentParams, window: &Window, cx: &App) -> AnyElement {
        self.rhs_editor.read(cx).tab_content(params, window, cx)
    }

    fn to_item_events(event: &EditorEvent, f: &mut dyn FnMut(ItemEvent)) {
        Editor::to_item_events(event, f);
    }

    fn for_each_project_item(&self, cx: &App, f: &mut dyn FnMut(gpui::EntityId, &dyn project::ProjectItem)) {
        self.rhs_editor.read(cx).for_each_project_item(cx, f);
    }

    fn buffer_kind(&self, cx: &App) -> ItemBufferKind {
        self.rhs_editor.read(cx).buffer_kind(cx)
    }

    fn active_project_path(&self, cx: &App) -> Option<project::ProjectPath> {
        self.rhs_editor.read(cx).active_project_path(cx)
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.rhs_editor.read(cx).is_dirty(cx)
    }

    fn has_conflict(&self, cx: &App) -> bool {
        self.rhs_editor.read(cx).has_conflict(cx)
    }

    fn has_deleted_file(&self, cx: &App) -> bool {
        self.rhs_editor.read(cx).has_deleted_file(cx)
    }

    fn capability(&self, cx: &App) -> Capability {
        self.rhs_editor.read(cx).capability(cx)
    }

    fn can_save(&self, cx: &App) -> bool {
        self.rhs_editor.read(cx).can_save(cx)
    }

    fn can_save_as(&self, cx: &App) -> bool {
        self.rhs_editor.read(cx).can_save_as(cx)
    }

    fn save(
        &mut self,
        options: SaveOptions,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Task<Result<(), Exception>> {
        self.rhs_editor.update(cx, |editor, cx| editor.save(options, project, window, cx))
    }

    fn save_as(
        &mut self,
        project: Entity<Project>,
        path: project::ProjectPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Task<Result<(), Exception>> {
        self.rhs_editor.update(cx, |editor, cx| editor.save_as(project, path, window, cx))
    }

    fn reload(
        &mut self,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Task<Result<(), Exception>> {
        self.rhs_editor.update(cx, |editor, cx| editor.reload(project, window, cx))
    }

    fn navigate(&mut self, data: Arc<dyn Any + Send>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.focused_editor().update(cx, |editor, cx| editor.navigate(data, window, cx))
    }

    fn deactivated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focused_editor().update(cx, |editor, cx| {
            editor.deactivated(window, cx);
        });
    }

    fn added_to_workspace(&mut self, workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace = workspace.weak_handle();
        self.rhs_editor.update(cx, |rhs_editor, cx| {
            rhs_editor.added_to_workspace(workspace, window, cx);
        });
        if let Some(lhs) = &self.lhs {
            lhs.editor.update(cx, |lhs_editor, cx| {
                lhs_editor.added_to_workspace(workspace, window, cx);
            });
        }
    }

    fn as_searchable(&self, handle: &Entity<Self>, _: &App) -> Option<Box<dyn SearchableItemHandle>> {
        Some(Box::new(handle.clone()))
    }

    fn pixel_position_of_cursor(&self, cx: &App) -> Option<gpui::Point<Pixels>> {
        self.focused_editor().read(cx).pixel_position_of_cursor(cx)
    }

    fn act_as_type<'a>(
        &'a self,
        type_id: TypeId,
        self_handle: &'a Entity<Self>,
        _: &'a App,
    ) -> Option<gpui::AnyEntity> {
        if type_id == TypeId::of::<Self>() {
            Some(self_handle.clone().into())
        } else if type_id == TypeId::of::<Editor>() {
            Some(self.rhs_editor.clone().into())
        } else {
            None
        }
    }
}

impl SearchableItem for SplittableEditor {
    type Match = Range<Anchor>;

    fn clear_matches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rhs_editor.update(cx, |editor, cx| {
            editor.clear_matches(window, cx);
        });
        if let Some(lhs_editor) = self.lhs_editor() {
            lhs_editor.update(cx, |editor, cx| {
                editor.clear_matches(window, cx);
            });
        }
    }

    fn update_matches(
        &mut self,
        matches: &[Self::Match],
        active_match_index: Option<usize>,
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.editor_for_token(token) else {
            return;
        };
        target.update(cx, |editor, cx| {
            editor.update_matches(matches, active_match_index, token, window, cx);
        });
    }

    fn search_bar_right_inset(&self, cx: &App) -> Pixels {
        self.rhs_editor.read(cx).search_bar_right_inset(cx)
    }

    fn search_bar_docked(&self, _: &App) -> bool {
        self.search_docked
    }

    fn search_bar_visibility_changed(&mut self, visible: bool, window: &mut Window, cx: &mut Context<Self>) {
        if visible {
            let side = self.focused_side();
            self.searched_side = Some(side);
            match side {
                SplitSide::Left => {
                    self.rhs_editor.update(cx, |editor, cx| {
                        editor.clear_matches(window, cx);
                    });
                }
                SplitSide::Right => {
                    if let Some(lhs) = &self.lhs {
                        lhs.editor.update(cx, |editor, cx| {
                            editor.clear_matches(window, cx);
                        });
                    }
                }
            }
        } else {
            self.searched_side = None;
        }
    }

    fn query_suggestion(
        &mut self,
        seed_query_override: Option<SeedQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        self.focused_editor().update(cx, |editor, cx| editor.query_suggestion(seed_query_override, window, cx))
    }

    fn activate_match(
        &mut self,
        index: usize,
        matches: &[Self::Match],
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.editor_for_token(token) else {
            return;
        };
        target.update(cx, |editor, cx| {
            editor.activate_match(index, matches, token, window, cx);
        });
    }

    fn select_matches(
        &mut self,
        matches: &[Self::Match],
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.editor_for_token(token) else {
            return;
        };
        target.update(cx, |editor, cx| {
            editor.select_matches(matches, token, window, cx);
        });
    }

    fn replace(
        &mut self,
        identifier: &Self::Match,
        query: &SearchQuery,
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.editor_for_token(token) else {
            return;
        };
        target.update(cx, |editor, cx| {
            editor.replace(identifier, query, token, window, cx);
        });
    }

    fn find_matches(
        &mut self,
        query: Arc<SearchQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Task<Vec<Self::Match>> {
        self.focused_editor().update(cx, |editor, cx| editor.find_matches(query, window, cx))
    }

    fn find_matches_with_token(
        &mut self,
        query: Arc<SearchQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Task<(Vec<Self::Match>, SearchToken)> {
        let token = self.search_token();
        let editor = self.focused_editor().downgrade();
        cx.spawn_in(window, async move |_, cx| {
            let Some(matches) = editor.update_in(cx, |editor, window, cx| editor.find_matches(query, window, cx)).ok()
            else {
                return (Vec::new(), token);
            };
            (matches.await, token)
        })
    }

    fn active_match_index(
        &mut self,
        direction: Direction,
        matches: &[Self::Match],
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.editor_for_token(token)?
            .update(cx, |editor, cx| editor.active_match_index(direction, matches, token, window, cx))
    }
}

impl EventEmitter<EditorEvent> for SplittableEditor {}
impl EventEmitter<SearchEvent> for SplittableEditor {}
impl Focusable for SplittableEditor {
    fn focus_handle(&self, cx: &App) -> gpui::FocusHandle {
        self.focused_editor().read(cx).focus_handle(cx)
    }
}

static SPLITTABLE_EDITOR_ACTIONS: std::sync::LazyLock<gpui::ActionTable<SplittableEditor>> =
    std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<SplittableEditor>::default();
        t.add(SplittableEditor::toggle_split);
        t.add(SplittableEditor::activate_pane_left);
        t.add(SplittableEditor::activate_pane_right);
        t
    });

impl Render for SplittableEditor {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let is_split = self.lhs.is_some();
        let inner = if is_split {
            let style = self.rhs_editor.read(cx).create_style(cx);
            // lint: expect(module_cycle)
            SplitEditorView::new(cx.entity(), style, self.split_state.clone()).into_any_element()
        } else {
            self.rhs_editor.clone().into_any_element()
        };

        let this = cx.entity().downgrade();
        let last_width = self.last_width;

        div()
            .id("splittable-editor")
            .action_table(&cx.entity(), &SPLITTABLE_EDITOR_ACTIONS)
            .size_full()
            .child(inner)
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let width = bounds.size.width;
                        if last_width == Some(width) {
                            return;
                        }
                        window.defer(cx, move |window, cx| {
                            this.update(cx, |this, cx| {
                                this.width_changed(width, window, cx);
                            })
                            .ok();
                        });
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::SplitSide;
    use super::files_label;
    use super::search_retarget;

    #[test]
    fn files_label_is_singular_for_one_file() {
        assert_eq!(files_label(1), "1 file");
        assert_eq!(files_label(2), "2 files");
        assert_eq!(files_label(12), "12 files");
    }

    #[test]
    fn search_retargets_only_when_open_on_the_other_side() {
        assert!(!search_retarget(None, SplitSide::Left));
        assert!(!search_retarget(None, SplitSide::Right));
        assert!(!search_retarget(Some(SplitSide::Left), SplitSide::Left));
        assert!(!search_retarget(Some(SplitSide::Right), SplitSide::Right));
        assert!(search_retarget(Some(SplitSide::Left), SplitSide::Right));
        assert!(search_retarget(Some(SplitSide::Right), SplitSide::Left));
    }
}
