use std::iter;

use ::git::Oid;
use ::git::RepoPath;
use ::git::blame::BlameEntry;
use ::git::status::FileStatus;
use actions::editor::BlamePreviousRevision;
use actions::editor::BlameRevision;
use actions::editor::CollapseAllDiffHunks;
use actions::editor::ExpandAllDiffHunks;
use actions::editor::GoToHunk;
use actions::editor::GoToPreviousHunk;
use actions::editor::OpenGitBlameCommit;
use actions::editor::ToggleAllDiffHunks;
use actions::editor::ToggleSelectedDiffHunks;
use actions::git::Restore;
use buffer_diff::BufferDiff;
use buffer_diff::DiffHunkStatus;
use buffer_diff::DiffHunkStatusKind;
use exception::Exception;
use gpui::FluentBuilder as _;
use gpui::InteractiveElement as _;
use gpui::ParentElement as _;
use gpui::Styled as _;
use multi_buffer::Anchor;
use multi_buffer::AnchorRangeExt as _;
use multi_buffer::MultiBufferOffset;
use multi_buffer::MultiBufferSnapshot;
use multi_buffer::RowInfo;
use multi_buffer::ToPoint as _;
use project::git_store::Repository;
use sum_tree::Bias;
use text::Selection;
use ui::Button;
use ui::Disableable as _;
use ui::h_flex;
use workspace::searchable::Direction;

use super::AnyElement;
use super::App;
use super::AppContext as _;
use super::Arc;
use super::Autoscroll;
use super::BlameRenderer;
use super::Buffer;
use super::BufferId;
use super::ButtonCommon as _;
use super::Clickable as _;
use super::Context;
use super::Debug;
use super::DisplayPoint;
use super::DisplayRow;
use super::Editor;
use super::EditorSnapshot;
use super::Entity;
use super::Focusable as _;
use super::FutureExt as _;
use super::FxHashMap;
use super::FxHashSet;
use super::GitBlame;
use super::GlobalBlameRenderer;
use super::IconButton;
use super::IconButtonShape;
use super::IconSize;
use super::IntoElement as _;
use super::MultiBufferDiffHunk;
use super::MultiBufferRow;
use super::Pixels;
use super::Point;
use super::Project;
use super::Range;
use super::RangeExt as _;
use super::SelectionEffects;
use super::Task;
use super::Tooltip;
use super::WeakEntity;
use super::Window;
use super::future;

pub(super) mod blame;

#[derive(Clone)]
struct ResolvedDiffHunk {
    buffer_range: Range<text::Anchor>,
    diff_base_byte_range: Range<usize>,
    status: DiffHunkStatus,
}

#[derive(Clone)]
struct ResolvedDiffHunks {
    diff: Entity<BufferDiff>,
    buffer: Option<Entity<Buffer>>,
    hunks: Vec<ResolvedDiffHunk>,
}

pub trait DiffHunkRenderer {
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
    ) -> AnyElement;

    fn render_hunk_as_staged(&self, status: &DiffHunkStatus, _cx: &App) -> bool {
        !status.has_secondary_hunk()
    }
}

pub struct DefaultDiffHunkRenderer;

impl DiffHunkRenderer for DefaultDiffHunkRenderer {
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
        render_diff_hunk_controls(row, *status, hunk_range, is_created_file, line_height, editor, window, cx)
    }
}

pub struct HiddenDiffHunkRenderer;

impl DiffHunkRenderer for HiddenDiffHunkRenderer {
    fn render_hunk_controls(
        &self,
        _row: u32,
        _status: &DiffHunkStatus,
        _hunk_range: Range<Anchor>,
        _is_created_file: bool,
        _line_height: Pixels,
        _editor: &Entity<Editor>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> AnyElement {
        gpui::Empty.into_any_element()
    }
}

pub struct HiddenUnstagedDiffHunkRenderer;

impl DiffHunkRenderer for HiddenUnstagedDiffHunkRenderer {
    fn render_hunk_controls(
        &self,
        _row: u32,
        _status: &DiffHunkStatus,
        _hunk_range: Range<Anchor>,
        _is_created_file: bool,
        _line_height: Pixels,
        _editor: &Entity<Editor>,
        _window: &mut Window,
        _cx: &mut App,
    ) -> AnyElement {
        gpui::Empty.into_any_element()
    }

    fn render_hunk_as_staged(&self, _status: &DiffHunkStatus, _cx: &App) -> bool {
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum DisplayDiffHunk {
    Folded {
        display_row: DisplayRow,
    },
    Unfolded {
        is_created_file: bool,
        diff_base_byte_range: Range<usize>,
        display_row_range: Range<DisplayRow>,
        multi_buffer_range: Range<Anchor>,
        status: DiffHunkStatus,
        word_diffs: Vec<Range<MultiBufferOffset>>,
    },
}

impl Editor {
    pub fn diff_hunks_in_ranges<'a>(
        &'a self,
        ranges: &'a [Range<Anchor>],
        buffer: &'a MultiBufferSnapshot,
    ) -> impl 'a + Iterator<Item = MultiBufferDiffHunk> {
        ranges.iter().flat_map(move |range| {
            let end_excerpt = buffer.excerpt_containing(range.end..range.end);
            let range = range.to_point(buffer);
            let peek_end =
                if range.end.row < buffer.max_row().0 { Point::new(range.end.row + 1, 0) } else { range.end };
            buffer.diff_hunks_in_range(range.start..peek_end).filter(move |hunk| {
                if let Some((_, excerpt_range)) = &end_excerpt
                    && let Some(end_anchor) = buffer.anchor_in_excerpt(excerpt_range.context.end)
                    && let Some(hunk_end_anchor) = buffer.anchor_in_excerpt(hunk.excerpt_range.context.end)
                    && hunk_end_anchor.cmp(&end_anchor, buffer).is_gt()
                {
                    false
                } else {
                    true
                }
            })
        })
    }

    fn resolve_diff_hunks(&self, hunks: Vec<MultiBufferDiffHunk>, cx: &App) -> Vec<ResolvedDiffHunks> {
        let multibuffer = self.buffer().read(cx);
        let mut hunks = hunks.into_iter().peekable();
        let mut resolved = Vec::new();

        while let Some(source_buffer_id) = hunks.peek().map(|hunk| hunk.buffer_id) {
            let hunks = iter::from_fn(|| hunks.next_if(|hunk| hunk.buffer_id == source_buffer_id)).collect::<Vec<_>>();
            let Some(diff) = multibuffer.diff_for(source_buffer_id) else {
                continue;
            };
            let diff_snapshot = diff.read(cx).snapshot(cx);
            let main_buffer_id = diff_snapshot.buffer_id();
            let buffer = multibuffer.buffer(main_buffer_id).or_else(|| {
                let project = self.project.as_ref()?;
                project.read(cx).buffer_for_id(main_buffer_id, cx)
            });
            let mut resolved_hunks = Vec::new();

            for hunk in hunks {
                if hunk.buffer_id == main_buffer_id {
                    resolved_hunks.push(ResolvedDiffHunk {
                        buffer_range: hunk.buffer_range,
                        diff_base_byte_range: hunk.diff_base_byte_range.start.0..hunk.diff_base_byte_range.end.0,
                        status: hunk.status,
                    });
                } else {
                    let diff_base_byte_range = hunk.diff_base_byte_range.start.0..hunk.diff_base_byte_range.end.0;
                    let Some(hunk) = diff_snapshot
                        .hunks_intersecting_base_text_range(
                            diff_base_byte_range.clone(),
                            diff_snapshot.buffer_snapshot(),
                        )
                        .find(|hunk| hunk.diff_base_byte_range == diff_base_byte_range)
                    else {
                        continue;
                    };
                    let kind = if hunk.buffer_range.start == hunk.buffer_range.end {
                        DiffHunkStatusKind::Deleted
                    } else if hunk.diff_base_byte_range.is_empty() {
                        DiffHunkStatusKind::Added
                    } else {
                        DiffHunkStatusKind::Modified
                    };
                    resolved_hunks.push(ResolvedDiffHunk {
                        buffer_range: hunk.buffer_range,
                        diff_base_byte_range: hunk.diff_base_byte_range,
                        status: DiffHunkStatus { kind, secondary: hunk.secondary_status },
                    });
                }
            }

            if !resolved_hunks.is_empty() {
                resolved.push(ResolvedDiffHunks { diff, buffer, hunks: resolved_hunks });
            }
        }

        resolved
    }

    pub(crate) fn diff_hunk_renderer(&self) -> Arc<dyn DiffHunkRenderer> {
        self.diff_hunk_renderer.clone().unwrap_or_else(|| Arc::new(DefaultDiffHunkRenderer))
    }

    pub(crate) fn set_diff_hunk_renderer(
        &mut self,
        renderer: Option<Arc<dyn DiffHunkRenderer>>,
        cx: &mut Context<Self>,
    ) {
        let had_renderer = self.diff_hunk_renderer.is_some();
        let has_renderer = renderer.is_some();
        self.diff_hunk_renderer = renderer;

        if !had_renderer && has_renderer {
            self.load_diff_task.take();
        } else if had_renderer && !has_renderer {
            self.buffer.update(cx, |buffer, cx| {
                buffer.set_all_diff_hunks_collapsed(cx);
            });

            if let Some(project) = self.project.clone() {
                self.load_diff_task = Some(
                    self.update_uncommitted_diff_for_buffer(&project, self.buffer.read(cx).all_buffers(), cx).shared(),
                );
            }
        }

        cx.notify();
    }

    pub(crate) fn set_diff_hunk_action_target(&mut self, target: Option<WeakEntity<Editor>>) {
        self.diff_hunk_action_target = target;
    }

    pub const fn blame(&self) -> Option<&Entity<GitBlame>> {
        self.blame.as_ref()
    }

    fn expand_selected_diff_hunks(&self, cx: &mut Context<Self>) {
        let ranges: Vec<_> = self.selections.disjoint_anchors().iter().map(Selection::range).collect();
        self.buffer.update(cx, |buffer, cx| buffer.expand_diff_hunks(&ranges, cx));
    }

    pub(crate) fn toggle_git_blame(&mut self, _: &actions::git::Blame, window: &mut Window, cx: &mut Context<Self>) {
        self.show_git_blame_gutter = !self.show_git_blame_gutter;

        if self.show_git_blame_gutter && !self.has_blame_entries(cx) {
            self.start_git_blame(true, window, cx);
        }

        cx.notify();
    }

    pub(crate) fn git_restore(&mut self, _: &Restore, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        let selections = self.selections.all(&self.display_snapshot(cx)).into_iter().map(|s| s.range()).collect();
        self.restore_hunks_in_ranges(selections, window, cx);
    }

    pub(crate) fn status_for_buffer_id(&self, buffer_id: BufferId, cx: &App) -> Option<FileStatus> {
        if let Some(status) =
            self.addons.iter().find_map(|(_, addon)| addon.override_status_for_buffer_id(buffer_id, cx))
        {
            return Some(status);
        }
        self.project.as_ref()?.read(cx).status_for_buffer_id(buffer_id, cx)
    }

    pub fn go_to_hunk_before_or_after_position(
        &mut self,
        snapshot: &EditorSnapshot,
        position: Point,
        direction: Direction,
        wrap_around: bool,
        window: &mut Window,
        cx: &mut Context<Editor>,
    ) {
        let row = if direction == Direction::Next {
            self.hunk_after_position(snapshot, position, wrap_around).map(|hunk| hunk.row_range.start)
        } else {
            self.hunk_before_position(snapshot, position, wrap_around)
        };

        if let Some(row) = row {
            let destination = Point::new(row.0, 0);
            let autoscroll = Autoscroll::center();

            // A folded file hides its hunks: open it, or the cursor lands in text that is not shown.
            for buffer_id in snapshot.buffer_snapshot().buffer_ids_for_range(destination..destination) {
                self.unfold_buffer(buffer_id, cx);
            }
            self.unfold_ranges(&[destination..destination], false, false, cx);
            self.change_selections(SelectionEffects::scroll(autoscroll), window, cx, |s| {
                s.select_ranges([destination..destination]);
            });
        }
    }

    pub(crate) fn set_expand_all_diff_hunks(&self, cx: &mut App) {
        self.buffer.update(cx, |buffer, cx| {
            buffer.set_all_diff_hunks_expanded(cx);
        });
    }

    pub(crate) fn expand_all_diff_hunks(
        &mut self,
        _: &ExpandAllDiffHunks,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.update(cx, |buffer, cx| buffer.expand_diff_hunks(&[Anchor::Min..Anchor::Max], cx));
    }

    pub(super) fn restore_file(&mut self, _: &actions::git::RestoreFile, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only(cx) {
            return;
        }
        let mut buffer_ids = FxHashSet::default();
        let display_snapshot = self.display_snapshot(cx);
        let snapshot = display_snapshot.buffer_snapshot();
        for selection in self.selections.all::<MultiBufferOffset>(&display_snapshot) {
            buffer_ids.extend(snapshot.buffer_ids_for_range(selection.range()));
        }

        let ranges =
            buffer_ids.into_iter().filter_map(|buffer_id| snapshot.range_for_buffer(buffer_id)).collect::<Vec<_>>();

        self.restore_hunks_in_ranges(ranges, window, cx);
    }

    /// Wraps to the buffer start if not all diff hunks are expanded.
    pub(super) fn restore_and_next(
        &mut self,
        _: &actions::git::RestoreAndNext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only(cx) {
            return;
        }
        let selections =
            self.selections.all(&self.display_snapshot(cx)).into_iter().map(|selection| selection.range()).collect();

        self.restore_hunks_in_ranges(selections, window, cx);

        let all_diff_hunks_expanded = self.buffer().read(cx).all_diff_hunks_expanded();
        let wrap_around = !all_diff_hunks_expanded;
        let snapshot = self.snapshot(cx);
        let position = self.selections.newest::<Point>(&snapshot.display_snapshot).head();

        self.go_to_hunk_before_or_after_position(&snapshot, position, Direction::Next, wrap_around, window, cx);
    }

    fn restore_diff_hunks(&self, hunks: Vec<ResolvedDiffHunks>, cx: &mut Context<Self>) {
        let mut revert_changes = Vec::new();
        for hunks in hunks {
            let Some(buffer) = hunks.buffer else {
                continue;
            };
            let diff_snapshot = hunks.diff.read(cx).snapshot(cx);
            let changes = hunks
                .hunks
                .into_iter()
                .filter_map(|hunk| {
                    if hunk.diff_base_byte_range == (0..0)
                        && hunk.buffer_range.start.is_min()
                        && hunk.buffer_range.end.is_max()
                    {
                        return None;
                    }
                    let original_text = diff_snapshot
                        .base_text()
                        .as_rope()
                        .slice(hunk.diff_base_byte_range.start..hunk.diff_base_byte_range.end);
                    Some((hunk.buffer_range, original_text))
                })
                .collect::<Vec<_>>();
            if !changes.is_empty() {
                revert_changes.push((buffer, changes));
            }
        }

        for (buffer, changes) in revert_changes {
            buffer.update(cx, |buffer, cx| {
                buffer.edit(changes.into_iter().map(|(range, text)| (range, text.to_string())), None, cx);
            });
        }
    }

    pub(super) fn go_to_next_hunk(&mut self, _: &GoToHunk, window: &mut Window, cx: &mut Context<Self>) {
        let snapshot = self.snapshot(cx);
        let selection = self.selections.newest::<Point>(&self.display_snapshot(cx));
        self.go_to_hunk_before_or_after_position(&snapshot, selection.head(), Direction::Next, true, window, cx);
    }

    pub(super) fn collapse_all_diff_hunks(
        &mut self,
        _: &CollapseAllDiffHunks,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.update(cx, |buffer, cx| buffer.collapse_diff_hunks(&[Anchor::Min..Anchor::Max], cx));
    }

    pub(crate) fn toggle_all_diff_hunks(
        &mut self,
        _: &ToggleAllDiffHunks,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_any_expanded_diff_hunks(cx) {
            self.collapse_all_diff_hunks(&CollapseAllDiffHunks, window, cx);
        } else {
            self.expand_all_diff_hunks(&ExpandAllDiffHunks, window, cx);
        }
    }

    pub(super) fn toggle_selected_diff_hunks(
        &mut self,
        _: &ToggleSelectedDiffHunks,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ranges: Vec<_> = self.selections.disjoint_anchors().iter().map(Selection::range).collect();
        self.toggle_diff_hunks_in_ranges(&ranges, cx);
    }

    pub(super) fn toggle_staged_selected_diff_hunks(
        &mut self,
        _: &actions::git::ToggleStaged,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ranges: Vec<_> = self.selections.disjoint_anchors().iter().map(Selection::range).collect();
        let task = self.save_buffers_for_ranges_if_needed(&ranges, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result: Result<(), Exception> = async {
                task.await?;
                this.update_in(cx, |this, window, cx| {
                    let snapshot = this.buffer.read(cx).snapshot(cx);
                    let hunks = this.diff_hunks_in_ranges(&ranges, &snapshot).collect();
                    this.apply_toggle(hunks, window, cx);
                })
            }
            .await;
            if let Err(error) = result {
                log::error!("{error:#}");
            }
        })
        .detach();
    }

    pub(super) fn stage_and_next(
        &mut self,
        _: &actions::git::StageAndNext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.do_stage_or_unstage_and_next(true, window, cx);
    }

    pub(super) fn unstage_and_next(
        &mut self,
        _: &actions::git::UnstageAndNext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.do_stage_or_unstage_and_next(false, window, cx);
    }

    fn apply_toggle(&self, hunks: Vec<MultiBufferDiffHunk>, _window: &mut Window, cx: &mut Context<Self>) {
        let hunks = self.resolve_diff_hunks(hunks, cx);
        if hunks.is_empty() {
            return;
        }
        if let Some(target) = self.diff_hunk_action_target.clone() {
            let result = target.update(cx, |editor, cx| {
                editor.toggle_resolved_diff_hunks(hunks, cx);
            });
            if let Err(error) = result {
                log::error!("{error:#}");
            }
            return;
        }
        self.toggle_resolved_diff_hunks(hunks, cx);
    }

    fn toggle_resolved_diff_hunks(&self, hunks: Vec<ResolvedDiffHunks>, cx: &mut Context<Self>) {
        for hunks in hunks {
            let Some(operations) = hunks.diff.read(cx).operations() else {
                continue;
            };
            let stage = if !operations.supports_unstaging() {
                true
            } else if !operations.supports_staging() {
                false
            } else {
                hunks.hunks.iter().any(|hunk| hunk.status.has_secondary_hunk())
            };
            let ranges = hunks.hunks.into_iter().map(|hunk| hunk.buffer_range).collect();
            if stage {
                operations.stage(hunks.diff, hunks.buffer, ranges, cx);
            } else {
                operations.unstage(hunks.diff, hunks.buffer, ranges, cx);
            }
        }
    }

    fn apply_stage_or_unstage(
        &self,
        stage: bool,
        hunks: Vec<MultiBufferDiffHunk>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hunks = self.resolve_diff_hunks(hunks, cx);
        if hunks.is_empty() {
            return;
        }
        if let Some(target) = self.diff_hunk_action_target.clone() {
            let result = target.update(cx, |editor, cx| {
                editor.stage_or_unstage_resolved_diff_hunks(stage, hunks, cx);
            });
            if let Err(error) = result {
                log::error!("{error:#}");
            }
            return;
        }
        self.stage_or_unstage_resolved_diff_hunks(stage, hunks, cx);
    }

    fn stage_or_unstage_resolved_diff_hunks(&self, stage: bool, hunks: Vec<ResolvedDiffHunks>, cx: &mut Context<Self>) {
        for hunks in hunks {
            let Some(operations) = hunks.diff.read(cx).operations() else {
                continue;
            };
            if (stage && !operations.supports_staging()) || (!stage && !operations.supports_unstaging()) {
                continue;
            }
            let ranges = hunks.hunks.into_iter().map(|hunk| hunk.buffer_range).collect();
            if stage {
                operations.stage(hunks.diff, hunks.buffer, ranges, cx);
            } else {
                operations.unstage(hunks.diff, hunks.buffer, ranges, cx);
            }
        }
    }

    fn apply_restore(&mut self, hunks: Vec<MultiBufferDiffHunk>, window: &mut Window, cx: &mut Context<Self>) {
        let hunks = self.resolve_diff_hunks(hunks, cx);
        if hunks.is_empty() {
            return;
        }
        if let Some(target) = self.diff_hunk_action_target.clone() {
            let result = target.update(cx, |editor, cx| {
                editor.restore_resolved_diff_hunks(hunks, window, cx);
            });
            if let Err(error) = result {
                log::error!("{error:#}");
            }
            return;
        }
        self.restore_resolved_diff_hunks(hunks, window, cx);
    }

    fn restore_resolved_diff_hunks(
        &mut self,
        hunks: Vec<ResolvedDiffHunks>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only(cx) {
            return;
        }
        let mut restorable_hunks = Vec::new();
        for hunks in hunks {
            let Some(operations) = hunks.diff.read(cx).operations() else {
                continue;
            };
            if !operations.supports_restore() {
                continue;
            }
            if operations.supports_unstaging() {
                let ranges = hunks.hunks.iter().map(|hunk| hunk.buffer_range.clone()).collect();
                operations.unstage(hunks.diff.clone(), hunks.buffer.clone(), ranges, cx);
            }
            restorable_hunks.push(hunks);
        }
        if restorable_hunks.is_empty() {
            return;
        }
        self.transact(window, cx, |editor, window, cx| {
            editor.restore_diff_hunks(restorable_hunks, cx);
            let selections = editor.selections.all::<MultiBufferOffset>(&editor.display_snapshot(cx));
            editor.change_selections(SelectionEffects::no_scroll(), window, cx, |selections_state| {
                selections_state.select(selections);
            });
        });
    }

    pub(super) fn clear_expanded_diff_hunks(&self, cx: &mut Context<Self>) -> bool {
        self.buffer.update(cx, |buffer, cx| {
            let ranges = vec![Anchor::Min..Anchor::Max];
            if !buffer.all_diff_hunks_expanded() && buffer.has_expanded_diff_hunks_in_ranges(&ranges, cx) {
                buffer.collapse_diff_hunks(&ranges, cx);
                true
            } else {
                false
            }
        })
    }

    pub(super) fn has_any_expanded_diff_hunks(&self, cx: &App) -> bool {
        if self.buffer.read(cx).all_diff_hunks_expanded() {
            return true;
        }
        let ranges = vec![Anchor::Min..Anchor::Max];
        self.buffer.read(cx).has_expanded_diff_hunks_in_ranges(&ranges, cx)
    }

    pub(super) fn toggle_single_diff_hunk(&self, range: Range<Anchor>, cx: &mut Context<Self>) {
        self.buffer.update(cx, |buffer, cx| {
            buffer.toggle_single_diff_hunk(range, cx);
        });
    }

    pub(super) fn open_git_blame_commit(
        &mut self,
        _: &OpenGitBlameCommit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_git_blame_commit_internal(window, cx);
    }

    pub(super) fn render_git_blame_gutter(&self, cx: &App) -> bool {
        !self.mode().is_minimap() && self.show_git_blame_gutter && self.has_blame_entries(cx)
    }

    pub(super) fn go_to_prev_hunk(&mut self, _: &GoToPreviousHunk, window: &mut Window, cx: &mut Context<Self>) {
        let snapshot = self.snapshot(cx);
        let selection = self.selections.newest::<Point>(&snapshot.display_snapshot);
        self.go_to_hunk_before_or_after_position(&snapshot, selection.head(), Direction::Prev, true, window, cx);
    }

    fn stage_or_unstage_diff_hunks(
        &self,
        stage: bool,
        ranges: Vec<Range<Anchor>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let task = self.save_buffers_for_ranges_if_needed(&ranges, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result: Result<(), Exception> = async {
                task.await?;
                this.update_in(cx, |this, window, cx| {
                    let snapshot = this.buffer.read(cx).snapshot(cx);
                    let hunks = this.diff_hunks_in_ranges(&ranges, &snapshot).collect();
                    this.apply_stage_or_unstage(stage, hunks, window, cx);
                })
            }
            .await;
            if let Err(error) = result {
                log::error!("{error:#}");
            }
        })
        .detach();
    }

    fn toggle_diff_hunks_in_ranges(&self, ranges: &[Range<Anchor>], cx: &mut Context<Editor>) {
        self.buffer.update(cx, |buffer, cx| {
            let expand = !buffer.has_expanded_diff_hunks_in_ranges(ranges, cx);
            buffer.expand_or_collapse_diff_hunks(ranges, expand, cx);
        });
    }

    pub fn set_blame(&mut self, blame: Entity<GitBlame>, window: &mut Window, cx: &mut Context<Self>) {
        self.blame_subscription = Some(cx.observe_in(&blame, window, |_, _, _, cx| cx.notify()));
        self.blame = Some(blame);
        self.show_git_blame_gutter = true;
        cx.notify();
    }

    fn start_git_blame(&mut self, user_triggered: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.blame.as_ref().is_some_and(|blame| blame.read(cx).is_static()) {
            return;
        }
        if let Some(project) = self.project() {
            if let Some(buffer) = self.buffer().read(cx).as_singleton()
                && buffer
                    .read(cx)
                    .file()
                    .is_none_or(|file| matches!(file.disk_state(), language::DiskState::Historic { .. }))
            {
                return;
            }

            let focused = self.focus_handle(cx).contains_focused(window, cx);

            let project = project.clone();
            let blame = cx.new(|cx| GitBlame::new(self.buffer.clone(), project, user_triggered, focused, cx));
            self.blame_subscription = Some(cx.observe_in(&blame, window, |_, _, _, cx| cx.notify()));
            self.blame = Some(blame);
        }
    }

    fn restore_hunks_in_ranges(&mut self, ranges: Vec<Range<Point>>, window: &mut Window, cx: &mut Context<Editor>) {
        let hunks = self.snapshot(cx).hunks_for_ranges(ranges);
        self.apply_restore(hunks, window, cx);
    }

    fn save_buffers_for_ranges_if_needed(
        &self,
        ranges: &[Range<Anchor>],
        cx: &mut Context<Editor>,
    ) -> Task<Result<(), Exception>> {
        let multibuffer = self.buffer.read(cx);
        let snapshot = multibuffer.read(cx);
        let buffer_ids: FxHashSet<_> =
            ranges.iter().flat_map(|range| snapshot.buffer_ids_for_range(range.clone())).collect();
        drop(snapshot);

        let mut buffers = FxHashSet::default();
        for buffer_id in buffer_ids {
            if let Some(buffer_entity) = multibuffer.buffer(buffer_id) {
                let buffer = buffer_entity.read(cx);
                if buffer.file().is_some_and(|file| file.disk_state().exists()) && buffer.is_dirty() {
                    buffers.insert(buffer_entity);
                }
            }
        }

        if let Some(project) = &self.project {
            project.update(cx, |project, cx| project.save_buffers(buffers, cx))
        } else {
            Task::ready(Ok(()))
        }
    }

    fn do_stage_or_unstage_and_next(&mut self, stage: bool, window: &mut Window, cx: &mut Context<Self>) {
        let ranges = self.selections.disjoint_anchor_ranges().collect::<Vec<_>>();

        if ranges.iter().any(|range| range.start != range.end) {
            self.stage_or_unstage_diff_hunks(stage, ranges, window, cx);
            return;
        }

        self.stage_or_unstage_diff_hunks(stage, ranges, window, cx);

        let all_diff_hunks_expanded = self.buffer().read(cx).all_diff_hunks_expanded();
        let wrap_around = !all_diff_hunks_expanded;
        let snapshot = self.snapshot(cx);
        let position = self.selections.newest::<Point>(&snapshot.display_snapshot).head();

        self.go_to_hunk_before_or_after_position(&snapshot, position, Direction::Next, wrap_around, window, cx);
    }

    fn open_git_blame_commit_internal(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<()> {
        let (blame_entry, repo) = self.blame_entry_at_cursor(cx)?;
        let renderer = Arc::clone(&cx.global::<GlobalBlameRenderer>().0);
        let workspace = self.workspace()?.downgrade();
        renderer.open_blame_commit(blame_entry, repo, workspace, window, cx);
        None
    }

    fn blame_entry_at_cursor(&self, cx: &mut Context<Self>) -> Option<(BlameEntry, Entity<Repository>)> {
        let blame = self.blame.clone()?;
        let snapshot = self.snapshot(cx);
        let cursor = self.selections.newest::<Point>(&snapshot.display_snapshot).head();
        let (buffer, point) = snapshot.buffer_snapshot().point_to_buffer_point(cursor)?;
        let (_, blame_entry) = blame
            .update(cx, |blame, cx| {
                blame
                    .blame_for_rows(
                        &[RowInfo {
                            buffer_id: Some(buffer.buffer_id()),
                            buffer_row: Some(point.row),
                            ..Default::default()
                        }],
                        cx,
                    )
                    .next()
            })
            .flatten()?;
        let repository = blame.read(cx).repository(cx, buffer.buffer_id())?;
        Some((blame_entry, repository))
    }

    fn blame_revision_target(&self, cx: &mut Context<Self>) -> Option<(RepoPath, Oid, Entity<Repository>)> {
        let (blame_entry, repository) = self.blame_entry_at_cursor(cx)?;
        let highlighted_sha = self.blame.as_ref().and_then(|blame| blame.read(cx).highlighted_sha());
        let (revision, path) = blame_entry.revision_target(highlighted_sha)?;
        Some((path, revision, repository))
    }

    fn blame_previous_revision_target(&self, cx: &mut Context<Self>) -> Option<(RepoPath, Oid, Entity<Repository>)> {
        let (blame_entry, repository) = self.blame_entry_at_cursor(cx)?;
        let (revision, path) = blame_entry.previous_revision_target()?;
        Some((path, revision, repository))
    }

    pub(super) fn blame_revision(&mut self, _: &BlameRevision, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, revision, repository)) = self.blame_revision_target(cx) else {
            cx.propagate();
            return;
        };
        self.open_blame_revision(path, revision, repository, window, cx);
    }

    pub(super) fn blame_previous_revision(
        &mut self,
        _: &BlamePreviousRevision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((path, revision, repository)) = self.blame_previous_revision_target(cx) else {
            cx.propagate();
            return;
        };
        self.open_blame_revision(path, revision, repository, window, cx);
    }

    fn open_blame_revision(
        &self,
        path: RepoPath,
        revision: Oid,
        repository: Entity<Repository>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace() else {
            return;
        };
        let renderer = Arc::clone(&cx.global::<GlobalBlameRenderer>().0);
        renderer.open_blame_revision(path, revision, repository, workspace.downgrade(), window, cx);
    }

    fn has_blame_entries(&self, cx: &App) -> bool {
        self.blame().is_some_and(|blame| blame.read(cx).has_generated_entries())
    }

    fn hunk_after_position(
        &self,
        snapshot: &EditorSnapshot,
        position: Point,
        wrap_around: bool,
    ) -> Option<MultiBufferDiffHunk> {
        let result = snapshot
            .buffer_snapshot()
            .diff_hunks_in_range(position..snapshot.buffer_snapshot().max_point())
            .find(|hunk| hunk.row_range.start.0 > position.row);

        if wrap_around {
            result.or_else(|| {
                snapshot
                    .buffer_snapshot()
                    .diff_hunks_in_range(Point::zero()..position)
                    .find(|hunk| hunk.row_range.end.0 < position.row)
            })
        } else {
            result
        }
    }

    fn hunk_before_position(
        &self,
        snapshot: &EditorSnapshot,
        position: Point,
        wrap_around: bool,
    ) -> Option<MultiBufferRow> {
        let result = snapshot.buffer_snapshot().diff_hunk_before(position);

        if wrap_around { result.or_else(|| snapshot.buffer_snapshot().diff_hunk_before(Point::MAX)) } else { result }
    }

    pub(super) fn update_uncommitted_diff_for_buffer(
        &self,
        project: &Entity<Project>,
        buffers: impl IntoIterator<Item = Entity<Buffer>>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let mut tasks = Vec::new();
        project.update(cx, |project, cx| {
            let git_store = project.git_store().clone();
            git_store.update(cx, |git_store, cx| {
                for buffer in buffers {
                    if worktree::File::from_dyn(buffer.read(cx).file()).is_some() {
                        tasks.push(git_store.open_uncommitted_diff(buffer, cx));
                    }
                }
            });
        });

        let editor = cx.entity();
        let buffer = self.buffer.clone();
        cx.spawn(async move |_, cx| {
            let diffs = future::join_all(tasks).await;
            if editor.read_with(cx, |editor, _cx| editor.diff_hunk_renderer.is_some()) {
                return;
            }

            buffer.update(cx, |buffer, cx| {
                for diff in diffs.into_iter().flatten() {
                    buffer.add_diff(diff, cx);
                }
            });
        })
    }
}

impl EditorSnapshot {
    pub(super) fn display_diff_hunks_for_rows<'a>(
        &'a self,
        display_rows: Range<DisplayRow>,
        folded_buffers: &'a FxHashSet<BufferId>,
    ) -> impl 'a + Iterator<Item = DisplayDiffHunk> {
        let buffer_start = DisplayPoint::new(display_rows.start, 0).to_point(self);
        let buffer_end = DisplayPoint::new(display_rows.end, 0).to_point(self);

        self.buffer_snapshot().diff_hunks_in_range(buffer_start..buffer_end).filter_map(|hunk| {
            if folded_buffers.contains(&hunk.buffer_id)
                || (hunk.row_range.is_empty() && self.buffer.all_diff_hunks_expanded())
            {
                return None;
            }

            let hunk_start_point = Point::new(hunk.row_range.start.0, 0);
            let hunk_end_point = if hunk.row_range.end > hunk.row_range.start {
                let last_row = MultiBufferRow(hunk.row_range.end.0 - 1);
                let line_len = self.buffer_snapshot().line_len(last_row);
                Point::new(last_row.0, line_len)
            } else {
                Point::new(hunk.row_range.end.0, 0)
            };

            let hunk_display_start = self.point_to_display_point(hunk_start_point, Bias::Left);
            let hunk_display_end = self.point_to_display_point(hunk_end_point, Bias::Right);

            let display_hunk = if hunk_display_start.column() != 0 {
                DisplayDiffHunk::Folded { display_row: hunk_display_start.row() }
            } else {
                let mut end_row = hunk_display_end.row();
                if hunk.row_range.end > hunk.row_range.start || hunk_display_end.column() > 0 {
                    end_row.0 += 1;
                }
                let is_created_file = hunk.is_created_file();
                let multi_buffer_range = hunk.multi_buffer_range.clone();

                DisplayDiffHunk::Unfolded {
                    status: hunk.status(),
                    diff_base_byte_range: hunk.diff_base_byte_range.start.0..hunk.diff_base_byte_range.end.0,
                    word_diffs: hunk.word_diffs,
                    display_row_range: hunk_display_start.row()..end_row,
                    multi_buffer_range,
                    is_created_file,
                }
            };

            Some(display_hunk)
        })
    }

    fn hunks_for_ranges(&self, ranges: impl IntoIterator<Item = Range<Point>>) -> Vec<MultiBufferDiffHunk> {
        let mut hunks = Vec::new();
        let mut processed_buffer_rows: FxHashMap<BufferId, FxHashSet<Range<text::Anchor>>> = FxHashMap::default();
        for query_range in ranges {
            let query_rows = MultiBufferRow(query_range.start.row)..MultiBufferRow(query_range.end.row + 1);
            for hunk in self
                .buffer_snapshot()
                .diff_hunks_in_range(Point::new(query_rows.start.0, 0)..Point::new(query_rows.end.0, 0))
            {
                // Include deleted hunks that are adjacent to the query range, because
                // otherwise they would be missed.
                let mut intersects_range = hunk.row_range.overlaps(&query_rows);
                if hunk.status().is_deleted() {
                    intersects_range |= hunk.row_range.start == query_rows.end;
                    intersects_range |= hunk.row_range.end == query_rows.start;
                }
                if intersects_range {
                    if !processed_buffer_rows
                        .entry(hunk.buffer_id)
                        .or_default()
                        .insert(hunk.buffer_range.start..hunk.buffer_range.end)
                    {
                        continue;
                    }
                    hunks.push(hunk);
                }
            }
        }

        hunks
    }
}

pub fn set_blame_renderer(renderer: impl BlameRenderer + 'static, cx: &mut App) {
    cx.set_global(GlobalBlameRenderer(Arc::new(renderer)));
}

fn render_diff_hunk_controls(
    row: u32,
    status: DiffHunkStatus,
    hunk_range: Range<Anchor>,
    is_created_file: bool,
    line_height: Pixels,
    editor: &Entity<Editor>,
    _window: &Window,
    cx: &App,
) -> AnyElement {
    let operations = hunk_range
        .start
        .buffer_id()
        .and_then(|buffer_id| editor.read(cx).buffer().read(cx).diff_for(buffer_id))
        .and_then(|diff| diff.read(cx).operations());
    let supports_staging = operations.as_ref().is_some_and(|operations| operations.supports_staging());
    let supports_unstaging = operations.as_ref().is_some_and(|operations| operations.supports_unstaging());
    let supports_restore = operations.as_ref().is_some_and(|operations| operations.supports_restore());
    let show_stage_or_unstage =
        (status.has_secondary_hunk() && supports_staging) || (!status.has_secondary_hunk() && supports_unstaging);
    let show_restore = supports_restore;
    let show_hunk_navigation = !editor.read(cx).buffer().read(cx).all_diff_hunks_expanded();

    if !show_stage_or_unstage && !show_restore && !show_hunk_navigation {
        return gpui::Empty.into_any_element();
    }

    h_flex()
        .h(line_height)
        .mr_1()
        .gap_1()
        .px_0p5()
        .pb_1()
        .border_x_1()
        .border_b_1()
        .border_color(theme::theme().colors().border_variant)
        .rounded_b_lg()
        .bg(theme::theme().colors().editor_background)
        .gap_1()
        .block_mouse_except_scroll()
        .shadow_md()
        .when(show_stage_or_unstage, |el| {
            el.child(if status.has_secondary_hunk() {
                Button::new(("stage", row as u64), "Stage")
                    .alpha(if status.is_pending() { 0.66 } else { 1.0 })
                    .tooltip({
                        let focus_handle = editor.focus_handle(cx);
                        move |_window, cx| {
                            Tooltip::for_action_in("Stage Hunk", &actions::git::ToggleStaged, &focus_handle, cx)
                        }
                    })
                    .on_click({
                        let editor = editor.clone();
                        move |_event, window, cx| {
                            editor.update(cx, |editor, cx| {
                                editor.stage_or_unstage_diff_hunks(
                                    true,
                                    vec![hunk_range.start..hunk_range.start],
                                    window,
                                    cx,
                                );
                            });
                        }
                    })
            } else {
                Button::new(("unstage", row as u64), "Unstage")
                    .alpha(if status.is_pending() { 0.66 } else { 1.0 })
                    .tooltip({
                        let focus_handle = editor.focus_handle(cx);
                        move |_window, cx| {
                            Tooltip::for_action_in("Unstage Hunk", &actions::git::ToggleStaged, &focus_handle, cx)
                        }
                    })
                    .on_click({
                        let editor = editor.clone();
                        move |_event, window, cx| {
                            editor.update(cx, |editor, cx| {
                                editor.stage_or_unstage_diff_hunks(
                                    false,
                                    vec![hunk_range.start..hunk_range.start],
                                    window,
                                    cx,
                                );
                            });
                        }
                    })
            })
        })
        .when(show_restore, |el| {
            el.child(
                Button::new(("restore", row as u64), "Restore")
                    .tooltip({
                        let focus_handle = editor.focus_handle(cx);
                        move |_window, cx| Tooltip::for_action_in("Restore Hunk", &Restore, &focus_handle, cx)
                    })
                    .on_click({
                        let editor = editor.clone();
                        move |_event, window, cx| {
                            editor.update(cx, |editor, cx| {
                                let snapshot = editor.snapshot(cx);
                                let point = hunk_range.start.to_point(snapshot.buffer_snapshot());
                                editor.restore_hunks_in_ranges(vec![point..point], window, cx);
                            });
                        }
                    })
                    .disabled(is_created_file),
            )
        })
        .when(show_hunk_navigation, |el| {
            el.child(
                IconButton::new(("next-hunk", row as u64), icons::ARROW_DOWN)
                    .shape(IconButtonShape::Square)
                    .icon_size(IconSize::Small)
                    // .disabled(!has_multiple_hunks)
                    .tooltip({
                        let focus_handle = editor.focus_handle(cx);
                        move |_window, cx| Tooltip::for_action_in("Next Hunk", &GoToHunk, &focus_handle, cx)
                    })
                    .on_click({
                        let editor = editor.clone();
                        move |_event, window, cx| {
                            editor.update(cx, |editor, cx| {
                                let snapshot = editor.snapshot(cx);
                                let position = hunk_range.end.to_point(snapshot.buffer_snapshot());
                                editor.go_to_hunk_before_or_after_position(
                                    &snapshot,
                                    position,
                                    Direction::Next,
                                    true,
                                    window,
                                    cx,
                                );
                                editor.expand_selected_diff_hunks(cx);
                            });
                        }
                    }),
            )
            .child(
                IconButton::new(("prev-hunk", row as u64), icons::ARROW_UP)
                    .shape(IconButtonShape::Square)
                    .icon_size(IconSize::Small)
                    // .disabled(!has_multiple_hunks)
                    .tooltip({
                        let focus_handle = editor.focus_handle(cx);
                        move |_window, cx| Tooltip::for_action_in("Previous Hunk", &GoToPreviousHunk, &focus_handle, cx)
                    })
                    .on_click({
                        let editor = editor.clone();
                        move |_event, window, cx| {
                            editor.update(cx, |editor, cx| {
                                let snapshot = editor.snapshot(cx);
                                let point = hunk_range.start.to_point(snapshot.buffer_snapshot());
                                editor.go_to_hunk_before_or_after_position(
                                    &snapshot,
                                    point,
                                    Direction::Prev,
                                    true,
                                    window,
                                    cx,
                                );
                                editor.expand_selected_diff_hunks(cx);
                            });
                        }
                    }),
            )
        })
        .into_any_element()
}
