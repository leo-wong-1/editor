use std::any::Any;
use std::any::TypeId;
use std::borrow::Cow;
use std::cmp;
use std::cmp::Ordering;
use std::iter;
use std::num::NonZeroU32;
use std::ops::Range;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Context as _;
use anyhow::Result;
use anyhow::anyhow;
use file_icons::FileIcons;
use futures::channel::oneshot;
use git::status::GitSummary;
use gpui::AnyElement;
use gpui::App;
use gpui::AppContext as _;
use gpui::AsyncWindowContext;
use gpui::Context;
use gpui::Entity;
use gpui::EntityId;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::InteractiveElement as _;
use gpui::IntoElement as _;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::Styled as _;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui_shared_string::SharedString;
use gpui_util::ResultExt as _;
use gpui_util::TryFutureExt as _;
use icons::IconName;
use language::Buffer;
use language::BufferRow;
use language::CharKind;
use language::CharScopeContext;
use language::LocalFile as _;
use language::PLAIN_TEXT;
use lsp_types::DiagnosticSeverity;
use multi_buffer::Anchor;
use multi_buffer::BufferOffset;
use multi_buffer::MultiBuffer;
use multi_buffer::MultiBufferOffset;
use multi_buffer::MultiBufferRow;
use multi_buffer::MultiBufferSnapshot;
use multi_buffer::ToPoint as _;
use project::Project;
use project::ProjectItem as _;
use project::ProjectPath;
use project::lsp_store::LanguageServerShowDocumentRequest;
use project::search::SearchQuery;
use rope::Point;
use rope::TextSummary;
use rustc_hash::FxHashMap;
use sum_tree::Bias;
use text::BufferSnapshot;
use text::OffsetRangeExt as _;
use ui::Color;
use ui::Icon;
use ui::IconDecorationKind;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::h_flex;
use util::paths::PathExt as _;
use workspace::ItemNavHistory;
use workspace::OpenOptions;
use workspace::OpenVisible;
use workspace::Pane;
use workspace::Workspace;
use workspace::invalid_item_view::InvalidItemView;
use workspace::item::Item;
use workspace::item::ItemBufferKind;
use workspace::item::ItemEvent;
use workspace::item::ProjectItem;
use workspace::item::ProjectItemKind;
use workspace::item::SaveOptions;
use workspace::item::SerializableItem;
use workspace::item::TabContentParams;
use workspace::path_link::OpenTarget;
use workspace::searchable::Direction;
use workspace::searchable::SearchEvent;
use workspace::searchable::SearchOptions;
use workspace::searchable::SearchToken;
use workspace::searchable::SearchableItem;
use workspace::searchable::SearchableItemHandle;
use workspace::searchable::SeedQuery;
use workspace::searchable::SelectSearchOptions;
use worktree::File;

use crate::Autoscroll;
use crate::Capability;
use crate::Editor;
use crate::EditorEvent;
use crate::FormatTarget;
use crate::NavigationData;
use crate::RowExt as _;
use crate::SelectionEffects;
use crate::display_map::HighlightKey;
use crate::display_map::ToDisplayPoint as _;
use crate::persistence::SerializedEditor;
use crate::scroll::ScrollAnchor;
use crate::scroll::ScrollOffset;

pub const MAX_TAB_TITLE_LEN: usize = 24;

impl Item for Editor {
    type Event = EditorEvent;

    fn act_as_type<'a>(
        &'a self,
        type_id: TypeId,
        self_handle: &'a Entity<Self>,
        cx: &'a App,
    ) -> Option<gpui::AnyEntity> {
        if TypeId::of::<Self>() == type_id {
            Some(self_handle.clone().into())
        } else if TypeId::of::<MultiBuffer>() == type_id {
            Some(self_handle.read(cx).buffer.clone().into())
        } else {
            None
        }
    }

    fn navigate(&mut self, data: Arc<dyn Any + Send>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(data) = data.downcast_ref::<NavigationData>() {
            let snapshot = self.display_snapshot(cx);
            let newest_selection = self.selections.newest::<Point>(&snapshot);
            let buffer = snapshot.buffer_snapshot();
            let offset = if buffer.can_resolve(&data.cursor_anchor) {
                data.cursor_anchor.to_point(buffer)
            } else {
                buffer.clip_point(data.cursor_position, Bias::Left)
            };
            let destination_anchor = buffer.anchor_before(offset);

            let mut scroll_anchor = data.scroll_anchor;
            if !buffer.can_resolve(&scroll_anchor.anchor) {
                scroll_anchor.anchor =
                    buffer.anchor_before(buffer.clip_point(Point::new(data.scroll_top_row, 0), Bias::Left));
            }

            let was_folded = || snapshot.folds_in_range(offset..offset).next().is_some();
            let buffer_was_folded = |cx: &Context<Self>| {
                destination_anchor.buffer_id().is_some_and(|buffer_id| self.is_buffer_folded(buffer_id, cx))
            };
            if newest_selection.head() == offset && !was_folded() && !buffer_was_folded(cx) {
                false
            } else {
                self.set_scroll_anchor(scroll_anchor, window, cx);
                self.change_selections(SelectionEffects::default().nav_history(false).unfold(), window, cx, |s| {
                    s.select_ranges([offset..offset]);
                });
                true
            }
        } else {
            false
        }
    }

    fn tab_tooltip_text(&self, cx: &App) -> Option<SharedString> {
        let multi_buffer = self.buffer().read(cx);
        if let Some(file) = multi_buffer
            .as_singleton()
            .and_then(|buffer| buffer.read(cx).file())
            .and_then(|file| File::from_dyn(Some(file)))
        {
            Some(file.worktree.read(cx).absolutize(&file.path).compact().to_string_lossy().into_owned().into())
        } else {
            let title = multi_buffer.title(cx);
            (!title.is_empty()).then(|| title.to_string().into())
        }
    }

    fn tab_content_text(&self, detail: usize, cx: &App) -> SharedString {
        if let Some(path) = path_for_buffer(&self.buffer, detail, true, cx) {
            path.to_string().into()
        } else {
            // Use the same logic as the displayed title for consistency
            self.buffer.read(cx).title(cx).to_string().into()
        }
    }

    fn suggested_filename(&self, cx: &App) -> SharedString {
        let multi_buffer = self.buffer.read(cx);
        let title = multi_buffer.title(cx);
        if let Some(buffer) = multi_buffer.as_singleton() {
            let buffer = buffer.read(cx);
            if buffer.file().is_none()
                && let Some(language) = buffer.language()
                && *language != *PLAIN_TEXT
                && let Some(suffix) = language.path_suffixes().first()
                && !suffix.is_empty()
                && !title.ends_with(&format!(".{suffix}"))
            {
                return format!("{title}.{suffix}").into();
            }
        }

        title.to_string().into()
    }

    fn tab_icon(&self, _: &Window, cx: &App) -> Option<Icon> {
        path_for_buffer(&self.buffer, 0, true, cx)
            .and_then(|path| FileIcons::get_icon(Path::new(&*path), cx))
            .map(Icon::from_path)
    }

    fn tab_content(&self, params: TabContentParams, _: &Window, cx: &App) -> AnyElement {
        let label_color = self
            .buffer()
            .read(cx)
            .as_singleton()
            .and_then(|buffer| {
                let buffer = buffer.read(cx);
                let path = buffer.project_path(cx)?;
                let buffer_id = buffer.buffer_id();
                let project = self.project()?.read(cx);
                let entry = project.entry_for_path(&path, cx)?;
                let status = project.git_store().read(cx).status_for_buffer_id(buffer_id, cx)?;

                Some(entry_git_aware_label_color(status.summary(), entry.is_ignored, params.selected))
            })
            .unwrap_or_else(|| entry_label_color(params.selected));

        let description = params.detail.and_then(|detail| {
            let description = self.tab_description(detail, cx)?;
            Some(util::truncate_and_trailoff(&description, params.max_title_len.unwrap_or(MAX_TAB_TITLE_LEN)))
        });

        // Whether the file was saved in the past but is now deleted.
        let was_deleted: bool = self
            .buffer()
            .read(cx)
            .as_singleton()
            .and_then(|buffer| buffer.read(cx).file())
            .is_some_and(|file| file.disk_state().is_deleted());

        h_flex()
            .gap_1()
            .when(!params.selected, |tab| tab.track_focus(&self.focus_handle))
            .when(params.truncate_title_middle, |this| this.w_full().min_w_0().overflow_hidden())
            .child(
                Label::new(if params.truncate_title_middle {
                    self.title(cx).to_string()
                } else {
                    util::truncate_and_trailoff(&self.title(cx), params.max_title_len.unwrap_or(MAX_TAB_TITLE_LEN))
                })
                .single_line()
                .color(label_color)
                .when(params.truncate_title_middle, |this| this.truncate_middle().flex_1())
                .when(params.preview, |this| this.italic())
                .when(was_deleted, |this| this.strikethrough()),
            )
            .when_some(description, |this, description| {
                this.child(
                    Label::new(description)
                        .single_line()
                        .size(LabelSize::XSmall)
                        .when(params.truncate_title_middle, |this| this.truncate_start().flex_shrink())
                        .color(Color::Muted),
                )
            })
            .into_any_element()
    }

    fn for_each_project_item(&self, cx: &App, f: &mut dyn FnMut(EntityId, &dyn project::ProjectItem)) {
        self.buffer.read(cx).for_each_buffer(&mut |buffer| f(buffer.entity_id(), buffer.read(cx)));
    }

    fn buffer_kind(&self, cx: &App) -> ItemBufferKind {
        if self.buffer.read(cx).is_singleton() { ItemBufferKind::Singleton } else { ItemBufferKind::Multibuffer }
    }

    fn active_project_path(&self, cx: &App) -> Option<ProjectPath> {
        self.active_buffer(cx)?.read(cx).project_path(cx)
    }

    fn can_save_as(&self, cx: &App) -> bool {
        self.buffer.read(cx).is_singleton()
    }

    fn set_nav_history(&mut self, history: ItemNavHistory, _window: &mut Window, _: &mut Context<Self>) {
        self.nav_history = Some(history);
    }

    fn side_card(&self, _: &App) -> Option<gpui::AnyView> {
        self.side_card.clone()
    }

    fn deactivated(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let selection = self.selections.newest_anchor();
        self.push_to_nav_history(selection.head(), None, true, false, cx);
    }

    fn workspace_deactivated(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.hide_hovered_link(cx);
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.buffer().read(cx).read(cx).is_dirty()
    }

    fn capability(&self, cx: &App) -> Capability {
        self.capability(cx)
    }

    fn has_deleted_file(&self, cx: &App) -> bool {
        self.buffer().read(cx).read(cx).has_deleted_file()
    }

    fn has_conflict(&self, cx: &App) -> bool {
        self.buffer().read(cx).read(cx).has_conflict()
    }

    fn can_save(&self, cx: &App) -> bool {
        if self.read_only(cx) {
            return false;
        }
        let buffer = &self.buffer().read(cx);
        if let Some(buffer) = buffer.as_singleton() { buffer.read(cx).project_path(cx).is_some() } else { true }
    }

    fn save(
        &mut self,
        options: SaveOptions,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        if self.read_only(cx) {
            return Task::ready(Ok(()));
        }
        let buffers = self.buffer().read(cx).all_buffers();

        let buffers_to_save = if self.buffer.read(cx).is_singleton() && !options.autosave {
            buffers
        } else {
            buffers
                .into_iter()
                // Skip untitled buffers: a multi-buffer (e.g. project search results) can
                // excerpt a buffer with no file on disk, which can only be persisted via
                // `save_as`. Trying to save it here errors and aborts the whole save.
                .filter(|buffer| {
                    let buffer = buffer.read(cx);
                    buffer.is_dirty() && !buffer.read_only() && buffer.file().is_some()
                })
                .collect()
        };

        cx.spawn_in(window, async move |this, cx| {
            if options.format {
                let format_task = this.update_in(cx, |editor, window, cx| {
                    let target = FormatTarget::Buffers(buffers_to_save.clone());
                    editor.perform_format(project.clone(), target, window, cx)
                })?;
                format_task.await?;
            }

            if !buffers_to_save.is_empty() {
                project.update(cx, |project, cx| project.save_buffers(buffers_to_save.clone(), cx)).await?;
            }

            Ok(())
        })
    }

    fn save_as(
        &mut self,
        project: Entity<Project>,
        path: ProjectPath,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let buffer = self.buffer().read(cx).as_singleton().expect("cannot call save_as on an excerpt list");

        project.update(cx, |project, cx| project.save_buffer_as(buffer, path, cx))
    }

    fn reload(&mut self, project: Entity<Project>, window: &mut Window, cx: &mut Context<Self>) -> Task<Result<()>> {
        let buffer = self.buffer().clone();
        let buffers = self.buffer.read(cx).all_buffers();
        let reload_buffers = project.update(cx, |project, cx| project.reload_buffers(buffers, true, cx));
        cx.spawn_in(window, async move |this, cx| {
            let transaction = reload_buffers.log_err().await;
            this.update(cx, |editor, cx| editor.request_autoscroll(Autoscroll::fit(), cx))?;
            buffer.update(cx, |buffer, cx| {
                if let Some(transaction) = transaction
                    && !buffer.is_singleton()
                {
                    buffer.push_transaction(&transaction.0, cx);
                }
            });
            Ok(())
        })
    }

    fn as_searchable(&self, handle: &Entity<Self>, _: &App) -> Option<Box<dyn SearchableItemHandle>> {
        Some(Box::new(handle.clone()))
    }

    fn pixel_position_of_cursor(&self, _: &App) -> Option<gpui::Point<Pixels>> {
        self.pixel_position_of_newest_cursor
    }

    fn added_to_workspace(&mut self, workspace: &mut Workspace, _window: &mut Window, cx: &mut Context<Self>) {
        self.workspace = Some(workspace.weak_handle());
        if let Some(workspace_entity) = &workspace.weak_handle().upgrade() {
            cx.subscribe(workspace_entity, |editor, _, event: &workspace::Event, _| {
                if matches!(event, workspace::Event::ModalOpened) {
                    editor.mouse_context_menu.take();
                }
            })
            .detach();
        }
    }

    fn to_item_events(event: &EditorEvent, f: &mut dyn FnMut(ItemEvent)) {
        match event {
            EditorEvent::Saved | EditorEvent::TitleChanged => {
                f(ItemEvent::UpdateTab);
                f(ItemEvent::UpdateActivePath);
            }

            EditorEvent::SelectionsChanged { local } if *local => {
                f(ItemEvent::UpdateActivePath);
            }

            // The tab bar's preview button depends on the language.
            EditorEvent::DirtyChanged | EditorEvent::CapabilityChanged | EditorEvent::LanguageChanged => {
                f(ItemEvent::UpdateTab);
            }

            EditorEvent::BufferEdited => {
                f(ItemEvent::Edit);
            }

            EditorEvent::BufferRangesUpdated { .. } | EditorEvent::BuffersRemoved { .. } => {
                f(ItemEvent::Edit);
            }

            // lint: expect(wildcard_match) only some variants matter here
            _ => {}
        }
    }

    fn preserve_preview(&self, cx: &App) -> bool {
        self.buffer.read(cx).preserve_preview(cx)
    }
}

impl SerializableItem for Editor {
    fn serialized_item_kind() -> &'static str {
        "Editor"
    }

    fn deserialize(
        project: Entity<Project>,
        _workspace: WeakEntity<Workspace>,
        state: serde_json::Value,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Entity<Self>>> {
        let serialized_editor = match serde_json::from_value::<SerializedEditor>(state) {
            Ok(serialized_editor) => serialized_editor,
            Err(error) => return Task::ready(Err(anyhow!(error).context("deserializing editor state"))),
        };

        let abs_path = serialized_editor.abs_path;
        let opened_buffer = project.update(cx, |project, cx| {
            let (worktree, path) = project.find_worktree(&abs_path, cx)?;
            let project_path = ProjectPath { worktree_id: worktree.read(cx).id(), path };
            Some(project.open_path(project_path, cx))
        });

        window.spawn(cx, async move |cx| {
            let buffer = match opened_buffer {
                Some(opened_buffer) => opened_buffer.await.context("Failed to open path in project")?.1,
                // The file is not in any worktree (e.g., opened as a standalone file). Open the
                // buffer directly rather than through `workspace.open_abs_path()`, which would also
                // add it to a pane; the caller adds the returned item to the right pane.
                None => project
                    .update(cx, |project, cx| project.open_local_buffer(&abs_path, cx))
                    .await
                    .with_context(|| format!("Failed to open buffer for {abs_path:?}"))?,
            };

            cx.update(|window, cx| cx.new(|cx| Editor::for_buffer(buffer, Some(project), window, cx)))
        })
    }

    fn serialize(&self, _workspace: &Workspace, cx: &App) -> Option<serde_json::Value> {
        if !self.serialize_buffer {
            return None;
        }
        let project = self.project.clone()?;
        let buffer = self.buffer().read(cx).as_singleton()?.read(cx);
        // Untitled buffers aren't kept: closing the window prompts to save them.
        let file = buffer.file()?;
        let worktree_id = file.worktree_id(cx);
        let abs_path = project
            .read(cx)
            .worktree_for_id(worktree_id, cx)
            .map(|worktree| worktree.read(cx).absolutize(file.path()))
            .or_else(|| {
                let full_path = file.full_path(cx);
                let project_path = project.read(cx).find_project_path(&full_path, cx)?;
                project.read(cx).absolute_path(&project_path, cx)
            })?;
        serde_json::to_value(SerializedEditor { abs_path }).log_err()
    }

    fn should_serialize(&self, event: &Self::Event) -> bool {
        // A tab serializes to its file's path, so only gaining or changing a file
        // (an untitled buffer saved, a file renamed) changes `workspace.json`.
        self.serialize_buffer && matches!(event, EditorEvent::Saved | EditorEvent::FileHandleChanged)
    }
}

#[derive(Debug, Default)]
struct EditorRestorationData {
    entries: FxHashMap<PathBuf, RestorationData>,
}

#[derive(Default, Debug)]
pub(crate) struct RestorationData {
    pub(crate) scroll_position: (BufferRow, gpui::Point<ScrollOffset>),
    pub(crate) folds: Vec<Range<Point>>,
    pub(crate) selections: Vec<Range<Point>>,
}

impl ProjectItem for Editor {
    type Item = Buffer;

    fn project_item_kind() -> Option<ProjectItemKind> {
        Some(ProjectItemKind("Editor"))
    }

    fn for_project_item(
        project: Entity<Project>,
        pane: Option<&Pane>,
        buffer: Entity<Buffer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut editor = Self::for_buffer(buffer.clone(), Some(project), window, cx);
        let multibuffer_snapshot = editor.buffer().read(cx).snapshot(cx);

        if let Some(buffer_snapshot) = editor.buffer().read(cx).snapshot(cx).as_singleton()
            && let Some(restoration_data) = Self::project_item_kind()
                .and_then(|kind| pane.as_ref()?.project_item_restoration_data.get(&kind))
                .and_then(|data| data.downcast_ref::<EditorRestorationData>())
                .and_then(|data| {
                    let file = File::from_dyn(buffer.read(cx).file())?;
                    data.entries.get(&file.abs_path(cx))
                })
        {
            if !restoration_data.folds.is_empty() {
                editor.fold_ranges(clip_ranges(&restoration_data.folds, buffer_snapshot), false, window, cx);
            }
            if !restoration_data.selections.is_empty() {
                editor.change_selections(SelectionEffects::no_scroll(), window, cx, |s| {
                    s.select_ranges(clip_ranges(&restoration_data.selections, buffer_snapshot));
                });
            }
            let (top_row, offset) = restoration_data.scroll_position;
            let anchor = multibuffer_snapshot.anchor_before(Point::new(top_row, 0));
            editor.set_scroll_anchor(ScrollAnchor { offset, anchor }, window, cx);
        }

        editor
    }

    fn for_broken_project_item(
        abs_path: &Path,
        e: &anyhow::Error,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<InvalidItemView> {
        Some(InvalidItemView::new(abs_path, e, window, cx))
    }
}

fn clip_ranges<'a>(
    original: impl IntoIterator<Item = &'a Range<Point>> + 'a,
    snapshot: &'a BufferSnapshot,
) -> Vec<Range<Point>> {
    original
        .into_iter()
        .map(|range| snapshot.clip_point(range.start, Bias::Left)..snapshot.clip_point(range.end, Bias::Right))
        .collect()
}

impl EventEmitter<SearchEvent> for Editor {}

impl Editor {
    /// Panes keep increasing `detail` until tabs for files with the same name look different.
    pub fn tab_description(&self, detail: usize, cx: &App) -> Option<SharedString> {
        let path = path_for_buffer(&self.buffer, detail, false, cx)?;
        let description = path.trim();
        if description.is_empty() { None } else { Some(description.to_owned().into()) }
    }

    pub(crate) fn update_restoration_data(
        &self,
        cx: &mut Context<Self>,
        write: impl for<'a> FnOnce(&'a mut RestorationData) + 'static,
    ) {
        if self.mode.is_minimap() {
            return;
        }

        let editor = cx.entity();
        cx.defer(move |cx| {
            editor.update(cx, |editor, cx| {
                let kind = Editor::project_item_kind()?;
                let pane = editor.workspace()?.read(cx).pane_for(&cx.entity())?;
                let buffer = editor.buffer().read(cx).as_singleton()?;
                let file_abs_path = File::from_dyn(buffer.read(cx).file())?.abs_path(cx);
                pane.update(cx, |pane, _| {
                    let data = pane
                        .project_item_restoration_data
                        .entry(kind)
                        .or_insert_with(|| Box::new(EditorRestorationData::default()) as Box<_>);
                    let data = if let Some(data) = data.downcast_mut::<EditorRestorationData>() {
                        data
                    } else {
                        *data = Box::new(EditorRestorationData::default());
                        data.downcast_mut::<EditorRestorationData>().expect("just written the type downcasted to")
                    };

                    let data = data.entries.entry(file_abs_path).or_default();
                    write(data);
                    Some(())
                })
            });
        });
    }
}

// Replace-all commonly expands several hits against the same line.
#[derive(Default)]
struct SearchHitContext {
    row: Option<u32>,
    text: String,
}

impl SearchHitContext {
    fn for_hit(&mut self, snapshot: &MultiBufferSnapshot, hit: &Range<Anchor>) -> (&str, Range<usize>) {
        let start = hit.start.to_point(snapshot);
        let end = hit.end.to_point(snapshot);
        let range = if start.row == end.row {
            if self.row != Some(start.row) {
                self.text.clear();
                self.text.extend(snapshot.text_for_range(
                    Point::new(start.row, 0)..Point::new(start.row, snapshot.line_len(MultiBufferRow(start.row))),
                ));
                self.row = Some(start.row);
            }
            start.column as usize..end.column as usize
        } else {
            self.row = None;
            self.text.clear();
            self.text.extend(snapshot.text_for_range(start..end));
            0..self.text.len()
        };
        (&self.text, range)
    }
}

impl SearchableItem for Editor {
    type Match = Range<Anchor>;

    fn get_matches(&self, _window: &mut Window, _: &mut App) -> (Vec<Range<Anchor>>, SearchToken) {
        (
            self.background_highlights
                .get(&HighlightKey::BufferSearchHighlights)
                .map_or(Vec::new(), |(_color, ranges)| ranges.iter().cloned().collect()),
            SearchToken::default(),
        )
    }

    fn clear_matches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.clear_background_highlights(HighlightKey::BufferSearchHighlights, cx).is_some() {
            // Occurrence highlights are suppressed while search results show.
            self.refresh_document_highlights(cx);
            self.refresh_selected_text_highlights(&self.display_snapshot(cx), false, window, cx);
            cx.emit(SearchEvent::MatchesInvalidated);
        }
    }

    fn update_matches(
        &mut self,
        matches: &[Range<Anchor>],
        active_match_index: Option<usize>,
        _token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing_range =
            self.background_highlights.get(&HighlightKey::BufferSearchHighlights).map(|(_, range)| range.as_ref());
        let updated = existing_range != Some(matches);
        let had_matches = self.has_background_highlights(HighlightKey::BufferSearchHighlights);
        // The text around the matches is dimmed, so they need no fill: a transparent highlight
        // is painted as an outline.
        self.highlight_background(
            HighlightKey::BufferSearchHighlights,
            matches,
            move |index, theme| {
                if active_match_index == Some(*index) {
                    theme.colors().search_active_match_background
                } else {
                    gpui::transparent_black()
                }
            },
            cx,
        );
        if had_matches != !matches.is_empty() {
            // Occurrence highlights are suppressed while search results show.
            self.refresh_document_highlights(cx);
            self.refresh_selected_text_highlights(&self.display_snapshot(cx), false, window, cx);
        }
        if updated {
            cx.emit(SearchEvent::MatchesInvalidated);
        }
    }

    fn supported_options(&self) -> SearchOptions {
        if self.in_project_search {
            SearchOptions { case: true, regex: true, replacement: false, select_all: true, find_in_results: true }
        } else {
            SearchOptions { case: true, regex: true, replacement: true, select_all: true, find_in_results: false }
        }
    }

    fn query_suggestion(
        &mut self,
        seed_query_override: Option<SeedQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        let setting = seed_query_override.unwrap_or(SeedQuery::Always);
        let snapshot = self.snapshot(window, cx);
        let selection = self.selections.newest_adjusted(&snapshot.display_snapshot);
        let buffer_snapshot = snapshot.buffer_snapshot();

        match setting {
            SeedQuery::Selection | SeedQuery::Always if !selection.is_empty() => {
                buffer_snapshot.text_for_range(selection.start..selection.end).collect()
            }
            SeedQuery::Selection => String::new(),
            SeedQuery::Always => {
                let (range, kind) =
                    buffer_snapshot.surrounding_word(selection.start, Some(CharScopeContext::Completion));
                if kind == Some(CharKind::Word) {
                    let text: String = buffer_snapshot.text_for_range(range).collect();
                    if !text.trim().is_empty() {
                        return text;
                    }
                }
                String::new()
            }
        }
    }

    fn activate_match(
        &mut self,
        index: usize,
        matches: &[Range<Anchor>],
        _token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.unfold_ranges(&[matches[index].clone()], false, true, cx);
        let range = self.range_for_match(&matches[index]);
        self.change_selections(SelectionEffects::scroll(Autoscroll::fit()), window, cx, |s| {
            s.select_ranges([range]);
        });
    }

    fn select_matches(
        &mut self,
        matches: &[Self::Match],
        _token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.unfold_ranges(matches, false, false, cx);
        self.change_selections(SelectionEffects::no_scroll(), window, cx, |s| s.select_ranges(matches.iter().cloned()));
    }
    fn replace(
        &mut self,
        identifier: &Self::Match,
        query: &SearchQuery,
        _token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let replacement = if query.replacement_requires_context() {
            let snapshot = self.buffer.read(cx).snapshot(cx);
            let mut context = SearchHitContext::default();
            let (line, hit) = context.for_hit(&snapshot, identifier);
            query.replacement_for(line, hit).map(|replacement| Arc::<str>::from(&*replacement))
        } else {
            query.replacement().map(Arc::<str>::from)
        };

        if let Some(replacement) = replacement {
            self.transact(window, cx, |this, _, cx| {
                this.edit([(identifier.clone(), replacement)], cx);
            });
        }
    }
    fn replace_all(
        &mut self,
        matches: &mut dyn Iterator<Item = &Self::Match>,
        query: &SearchQuery,
        _token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.buffer.read(cx).snapshot(cx);
        let mut edits = vec![];

        // A regex might have replacement variables so we cannot apply
        // the same replacement to all matches
        if query.replacement_requires_context() {
            let mut context = SearchHitContext::default();
            edits = matches
                .filter_map(|m| {
                    let (line, hit) = context.for_hit(&snapshot, m);
                    query.replacement_for(line, hit).map(|replacement| (m.clone(), Arc::from(&*replacement)))
                })
                .collect();
        } else if let Some(replacement) = query.replacement().map(Arc::<str>::from) {
            edits = matches.map(|m| (m.clone(), Arc::clone(&replacement))).collect();
        }

        if !edits.is_empty() {
            self.transact(window, cx, |this, _, cx| {
                this.edit(edits, cx);
            });
        }
    }

    /// Takes the current cursor position and finds the next match in the
    /// provided `direction`, the provide `count` number of times, wrapping
    /// around if necessary.
    fn match_index_for_direction(
        &mut self,
        matches: &[Range<Anchor>],
        current_index: usize,
        direction: Direction,
        count: usize,
        _token: SearchToken,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        if count == 0 {
            return current_index;
        }

        let cursor = if self.selections.disjoint_anchors_arc().len() == 1 {
            self.selections.newest_anchor().head()
        } else {
            matches[current_index].start
        };

        let buffer = self.buffer().read(cx).snapshot(cx);
        let new_idx = (match direction {
            Direction::Next => matches.iter().position(|m| m.start.cmp(&cursor, &buffer).is_gt()).unwrap_or(0),
            Direction::Prev => {
                matches.iter().rposition(|m| m.end.cmp(&cursor, &buffer).is_lt()).unwrap_or(matches.len() - 1)
            }
        })
        .cast_signed();

        // We'll use `count - 1` because the first jump to the next or previous
        // match already happens in the scenario above, when we find the next or
        // previous match starting from the cursor position.
        let count = count.saturating_sub(1);
        let count = match direction {
            Direction::Prev => -count.cast_signed(),
            Direction::Next => count.cast_signed(),
        };

        #[expect(clippy::modulo_arithmetic, reason = "negative remainder is handled below")]
        let new_idx = (new_idx + count) % matches.len().cast_signed();
        let new_idx = if new_idx.is_negative() {
            // We need a `matches.len() - 1` here in case `next_idx` has now been
            // set to `0`, otherwise we'd end up returning `matches.len()`, which
            // would be out of bounds.
            new_idx + (matches.len() - 1).cast_signed()
        } else {
            new_idx
        };
        assert!(new_idx < matches.len().cast_signed());
        new_idx as usize
    }

    fn find_matches(
        &mut self,
        query: Arc<SearchQuery>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Vec<Range<Anchor>>> {
        let buffer = self.buffer().read(cx).snapshot(cx);
        let executor = cx.background_executor().clone();
        cx.background_spawn(async move {
            let mut ranges = Vec::new();

            let num_cpus = executor.num_cpus();
            {
                let range = buffer.anchor_before(MultiBufferOffset(0))..buffer.anchor_after(buffer.len());
                for (search_buffer, search_range, deleted_hunk_anchor) in
                    buffer.range_to_buffer_ranges_with_deleted_hunks(range)
                {
                    let query = Arc::clone(&query);

                    let mut results = Vec::new();
                    executor
                        .scoped(|scope| {
                            for search_range in
                                chunk_search_range(search_buffer.text.clone(), &query, num_cpus as u32, search_range)
                            {
                                let query = Arc::clone(&query);
                                let buffer = buffer.clone();

                                let (tx, rx) = oneshot::channel();
                                results.push(rx);
                                scope.spawn(async move {
                                    let chunk_result = query
                                        .search(search_buffer, Some(search_range.clone()))
                                        .await
                                        .into_iter()
                                        .filter_map(|match_range| {
                                            let start =
                                                search_buffer.anchor_after(search_range.start + match_range.start);
                                            let end = search_buffer.anchor_before(search_range.start + match_range.end);
                                            if let Some(deleted_hunk_anchor) = deleted_hunk_anchor {
                                                Some(
                                                    deleted_hunk_anchor.with_diff_base_anchor(start)
                                                        ..deleted_hunk_anchor.with_diff_base_anchor(end),
                                                )
                                            } else {
                                                buffer.anchor_range_in_buffer(start..end)
                                            }
                                        })
                                        .collect::<Vec<_>>();
                                    _ = tx.send(chunk_result);
                                });
                            }
                        })
                        .await;

                    for rx in results {
                        if let Ok(results) = rx.await {
                            ranges.extend(results);
                        }
                    }
                }
            }

            ranges
        })
    }

    fn active_match_index(
        &mut self,
        direction: Direction,
        matches: &[Range<Anchor>],
        _token: SearchToken,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        active_match_index(
            direction,
            matches,
            &self.selections.newest_anchor().head(),
            &self.buffer().read(cx).snapshot(cx),
        )
    }

    fn search_bar_visibility_changed(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) {
        self.expect_bounds_change = self.last_bounds;
    }

    fn search_bar_right_inset(&self, _: &App) -> Pixels {
        self.minimap_width
    }

    fn set_select_search_options(
        &mut self,
        select_search_options: Option<SelectSearchOptions>,
        _cx: &mut Context<Self>,
    ) {
        if self.select_next_options == select_search_options {
            return;
        }

        self.select_next_options = select_search_options;
        self.select_next_state = None;
        self.select_prev_state = None;
    }
}

pub fn active_match_index(
    direction: Direction,
    ranges: &[Range<Anchor>],
    cursor: &Anchor,
    buffer: &MultiBufferSnapshot,
) -> Option<usize> {
    if ranges.is_empty() {
        None
    } else {
        let r = ranges.binary_search_by(|probe| {
            if probe.end.cmp(cursor, buffer).is_lt() {
                Ordering::Less
            } else if probe.start.cmp(cursor, buffer).is_gt() {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        });
        match direction {
            Direction::Prev => match r {
                Ok(i) => Some(i),
                Err(i) => Some(i.saturating_sub(1)),
            },
            Direction::Next => match r {
                Ok(i) | Err(i) => Some(cmp::min(i, ranges.len() - 1)),
            },
        }
    }
}

/// Opens a path-like target (e.g. `items.rs:100:5`) in the workspace, moving the cursor
/// to the one-based row/column if present. Returns whether the target was opened.
pub async fn open_resolved_target(
    workspace: &WeakEntity<Workspace>,
    open_target: &OpenTarget,
    cx: &mut AsyncWindowContext,
) -> Result<bool> {
    let path_to_open = open_target.path();
    let mut opened_items = workspace
        .update_in(cx, |workspace, window, cx| {
            workspace.open_paths(
                vec![path_to_open.path.clone()],
                OpenOptions { visible: Some(OpenVisible::OnlyDirectories), ..Default::default() },
                None,
                window,
                cx,
            )
        })
        .context("workspace update")?
        .await;
    if opened_items.len() != 1 {
        log::error!("Received {} items for one path {path_to_open:?}", opened_items.len());
    }
    let Some(opened_item) = opened_items.pop() else {
        return Ok(false);
    };

    if open_target.is_file() {
        let Some(opened_item) = opened_item else {
            return Ok(false);
        };
        let opened_item = opened_item.with_context(|| format!("opening {:?}", path_to_open.path))?;
        if let Some(row) = path_to_open.row
            && let Some(editor) = opened_item.downcast::<Editor>()
        {
            let column = path_to_open.column.unwrap_or(0);
            editor
                .downgrade()
                .update_in(cx, |editor, window, cx| {
                    if let Some(buffer) = editor.buffer().read(cx).as_singleton() {
                        let point = buffer
                            .read(cx)
                            .snapshot()
                            .point_from_external_input(row.saturating_sub(1), column.saturating_sub(1));
                        editor.go_to_singleton_buffer_point(point, window, cx);
                    }
                })
                .log_err();
        }
        Ok(true)
    } else if open_target.is_dir() {
        workspace.update(cx, |workspace, cx| {
            workspace.project().update(cx, |_, cx| {
                cx.emit(project::Event::ActivateProjectPanel);
            });
        })?;
        Ok(true)
    } else {
        Ok(false)
    }
}

pub const fn entry_label_color(selected: bool) -> Color {
    if selected { Color::Default } else { Color::Muted }
}

pub const fn entry_diagnostic_aware_icon_name_and_color(
    diagnostic_severity: Option<DiagnosticSeverity>,
) -> Option<(IconName, Color)> {
    match diagnostic_severity {
        Some(DiagnosticSeverity::ERROR) => Some((IconName::Close, Color::Error)),
        Some(DiagnosticSeverity::WARNING) => Some((IconName::Triangle, Color::Warning)),
        _ => None,
    }
}

pub const fn entry_diagnostic_aware_icon_decoration_and_color(
    diagnostic_severity: Option<DiagnosticSeverity>,
) -> Option<(IconDecorationKind, Color)> {
    match diagnostic_severity {
        Some(DiagnosticSeverity::ERROR) => Some((IconDecorationKind::X, Color::Error)),
        Some(DiagnosticSeverity::WARNING) => Some((IconDecorationKind::Triangle, Color::Warning)),
        _ => None,
    }
}

pub fn entry_git_aware_label_color(git_status: GitSummary, ignored: bool, selected: bool) -> Color {
    let tracked = git_status.index + git_status.worktree;
    if git_status.conflict > 0 {
        Color::Conflict
    } else if tracked.deleted > 0 {
        Color::Deleted
    } else if tracked.modified > 0 {
        Color::Modified
    } else if tracked.added > 0 || git_status.untracked > 0 {
        Color::Created
    } else if ignored {
        Color::Ignored
    } else {
        entry_label_color(selected)
    }
}

fn path_for_buffer<'a>(
    buffer: &Entity<MultiBuffer>,
    height: usize,
    include_filename: bool,
    cx: &'a App,
) -> Option<Cow<'a, str>> {
    let file = buffer.read(cx).as_singleton()?.read(cx).file()?;
    path_for_file(file, height, include_filename, cx)
}

fn path_for_file<'a>(
    file: &'a Arc<dyn language::File>,
    mut height: usize,
    include_filename: bool,
    cx: &'a App,
) -> Option<Cow<'a, str>> {
    File::from_dyn(Some(file))?;

    let file = file.as_ref();
    // Ensure we always render at least the filename.
    height += 1;

    let mut prefix = file.path().as_ref();
    while height > 0 {
        if let Some(parent) = prefix.parent() {
            prefix = parent;
            height -= 1;
        } else {
            break;
        }
    }

    // The full_path method allocates, so avoid calling it if height is zero.
    if height > 0 {
        let mut full_path = file.full_path(cx);
        if !include_filename && !full_path.pop() {
            return None;
        }
        Some(full_path.to_string_lossy().into_owned().into())
    } else {
        let mut path = file.path().strip_prefix(prefix).ok()?;
        if !include_filename {
            path = path.parent()?;
        }
        Some(path.display().into())
    }
}

/// Restores serialized buffer contents by overwriting the buffer with saved text.
/// This is somewhat wasteful since we load the whole buffer from disk then overwrite it,
/// but keeps implementation simple as we don't need to persist all metadata from loading
/// (git diff base, etc.).
fn chunk_search_range(
    buffer: BufferSnapshot,
    query: &SearchQuery,
    num_cpus: u32,
    initial_range: Range<BufferOffset>,
) -> Box<dyn Iterator<Item = Range<usize>> + 'static> {
    let range = initial_range.to_offset(&buffer);
    if range.is_empty() {
        return Box::new(iter::empty());
    }

    let summary: TextSummary = buffer.text_summary_for_range(initial_range);
    let num_chunks = if !query.is_regex() && !query.as_str().contains('\n') {
        NonZeroU32::new(summary.lines.row.saturating_add(1).min(num_cpus.max(1)))
    } else {
        NonZeroU32::new(1)
    };

    let Some(num_chunks) = num_chunks else {
        return Box::new(iter::empty());
    };

    let mut chunk_start = range.start;
    let rope = buffer.as_rope().clone();
    let range_end = range.end;
    let average_chunk_length = summary.len.div_ceil(num_chunks.get() as usize);
    Box::new(iter::from_fn(move || {
        if chunk_start >= range_end {
            return None;
        }
        let candidate_position = chunk_start + average_chunk_length;
        let adjusted = rope.ceil_char_boundary(candidate_position);
        let mut as_point = rope.offset_to_point(adjusted);
        as_point.row += 1;
        as_point.column = 0;
        let end_offset = buffer.point_to_offset(as_point).min(range_end);
        let ret = chunk_start..end_offset;
        chunk_start = end_offset;
        Some(ret)
    }))
}

fn rows_on_screen(scroll_top: f64, visible_lines: f64, start_row: f64, end_row: f64) -> bool {
    let scroll_bottom = scroll_top + visible_lines;
    start_row >= scroll_top && start_row < scroll_bottom && end_row >= scroll_top && end_row < scroll_bottom
}

pub(crate) fn handle_lsp_show_document(
    workspace: &mut Workspace,
    request: &LanguageServerShowDocumentRequest,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Task<()> {
    let request = request.clone();
    if request.external {
        cx.open_url(request.uri.as_str());
        request.respond(true);
        return Task::ready(());
    }
    let Ok(abs_path) = request.uri.to_file_path() else {
        log::error!("language server requested to show document with unsupported uri {}", request.uri.as_str());
        request.respond(false);
        return Task::ready(());
    };
    let active_editor_id = workspace.active_item_as::<Editor>(cx).map(|editor| editor.entity_id());
    let open_task = workspace.open_abs_path(
        abs_path,
        OpenOptions { visible: Some(OpenVisible::None), focus: Some(request.take_focus), ..OpenOptions::default() },
        window,
        cx,
    );
    cx.spawn_in(window, async move |_, cx| {
        let success = match open_task.await {
            Ok(item) => match item.downcast::<Editor>().zip(request.selection) {
                Some((editor, selection)) => editor
                    .update_in(cx, |editor, window, cx| {
                        let display_snapshot = editor.display_snapshot(cx);
                        let snapshot = display_snapshot.buffer_snapshot();
                        let range = language::range_from_lsp(selection);
                        let start = snapshot.point_utf16_to_offset(snapshot.clip_point_utf16(range.start, Bias::Left));
                        let end = snapshot.point_utf16_to_offset(snapshot.clip_point_utf16(range.end, Bias::Left));
                        // A server placing the cursor in the editor being typed in must not recenter it.
                        let target_on_screen = active_editor_id == Some(cx.entity_id())
                            && editor.visible_line_count().is_some_and(|visible_lines| {
                                rows_on_screen(
                                    editor.scroll_manager.scroll_position(&display_snapshot, cx).y,
                                    visible_lines,
                                    start.to_display_point(&display_snapshot).row().as_f64(),
                                    end.to_display_point(&display_snapshot).row().as_f64(),
                                )
                            });
                        let autoscroll = if target_on_screen { Autoscroll::fit() } else { Autoscroll::center() };
                        editor.change_selections(SelectionEffects::scroll(autoscroll), window, cx, |selections| {
                            selections.select_ranges([start..end]);
                        });
                    })
                    .is_ok(),
                None => true,
            },
            Err(error) => {
                log::error!("failed to show document for a language server: {error:#}");
                false
            }
        };
        request.respond(success);
    })
}

#[cfg(test)]
mod show_document_tests {
    use super::rows_on_screen;

    #[test]
    fn rows_on_screen_requires_both_ends_visible() {
        assert!(rows_on_screen(10., 20., 10., 29.));
        assert!(!rows_on_screen(10., 20., 9., 12.));
        assert!(!rows_on_screen(10., 20., 12., 30.));
        assert!(!rows_on_screen(10., 20., 40., 41.));
    }
}
