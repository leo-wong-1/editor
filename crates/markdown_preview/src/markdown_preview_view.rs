use std::any::TypeId;
use std::borrow::Cow;
use std::cmp::min;
use std::ops::Range;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use actions::DecreaseBufferFontSize;
use actions::IncreaseBufferFontSize;
use actions::ResetBufferFontSize;
use anyhow::Context as _;
use anyhow::Result;
use editor::Editor;
use editor::EditorEvent;
use editor::MAX_TAB_TITLE_LEN;
use editor::SelectionEffects;
use editor::items::open_resolved_target;
use editor::scroll::Autoscroll;
use gpui::AnyElement;
use gpui::AnyView;
use gpui::App;
use gpui::AppContext as _;
use gpui::ClipboardItem;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::ImageSource;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::IsZero as _;
use gpui::ListOffset;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::Render;
use gpui::RetainAllImageCache;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::Task;
use gpui::TaskExt as _;
use gpui::WeakEntity;
use gpui::Window;
use gpui::div;
use gpui::px;
use gpui_shared_string::SharedString;
use gpui_util::ResultExt as _;
use language::Buffer;
use language::LanguageRegistry;
use markdown::Markdown;
use markdown::MarkdownElement;
use markdown::MarkdownListState;
use markdown::MarkdownOptions;
use multi_buffer::MultiBufferOffset;
use path::rel_path::RelPath;
use project::Project;
use project::ProjectPath;
use project::search::SearchQuery;
use theme::built_in::BUFFER_LINE_HEIGHT;
use ui::Color;
use ui::ContextMenu;
use ui::Icon;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::LinkPreview;
use ui::ScrollAxes;
use ui::Scrollbars;
use ui::WithScrollbar as _;
use ui::h_flex;
use ui::right_click_menu;
use ui::utils::WithRemSize;
use util::markdown::source_position_from_fragment;
use util::markdown::split_local_url_fragment;
use util::paths::PathWithPosition;
use workspace::ItemNavHistory;
use workspace::Pane;
use workspace::SaveIntent;
use workspace::Workspace;
use workspace::item::Item;
use workspace::item::ItemBufferKind;
use workspace::item::ItemEvent;
use workspace::item::SaveOptions;
use workspace::item::SerializableItem;
use workspace::item::TabContentParams;
use workspace::notifications::NotifyResultExt as _;
use workspace::notifications::NotifyTaskExt as _;
use workspace::path_link::PathMatching;
use workspace::path_link::resolve_open_target;
use workspace::searchable::Direction;
use workspace::searchable::SearchEvent;
use workspace::searchable::SearchOptions;
use workspace::searchable::SearchToken;
use workspace::searchable::SearchableItem;
use workspace::searchable::SearchableItemHandle;
use workspace::searchable::SeedQuery;

use crate::CloseAndReturnToEditor;
use crate::ScrollDown;
use crate::ScrollDownByItem;
use crate::ScrollPageDown;
use crate::ScrollPageUp;
use crate::ScrollToBottom;
use crate::ScrollToTop;
use crate::ScrollUp;
use crate::ScrollUpByItem;
use crate::markdown_preview_style::adjust_preview_font_size;
use crate::markdown_preview_style::preview_font_size;
use crate::markdown_preview_style::preview_markdown_style;
use crate::markdown_preview_style::reset_preview_font_size;
use crate::mermaid_diagrams::MermaidDiagrams;

const REPARSE_DEBOUNCE: Duration = Duration::from_millis(200);
/// The rendered content is centered and capped at this width, for readability.
const MAX_CONTENT_WIDTH: Pixels = px(1200.);

pub struct MarkdownPreviewView {
    workspace: WeakEntity<Workspace>,
    active_editor: Option<EditorState>,
    focus_handle: FocusHandle,
    markdown: Entity<Markdown>,
    mermaid_diagrams: Entity<MermaidDiagrams>,
    _markdown_subscription: Subscription,
    /// The diagrams entity isn't a view, so its notifications (a raster
    /// finished rendering) must re-render this view, or the cached pane keeps
    /// replaying a frame that paints the old, already-freed raster.
    _mermaid_subscription: Subscription,
    active_source_index: Option<usize>,
    list_state: MarkdownListState,
    image_cache: Entity<RetainAllImageCache>,
    base_directory: Option<PathBuf>,
    pending_update_task: Option<Task<Result<()>>>,
    hovered_url: Option<SharedString>,
    /// Search results depend on the parsed markdown, which lags behind the source while a
    /// background parse is in flight. Tracked so matches can be invalidated once it lands.
    markdown_parse_pending: bool,
    nav_history: Option<ItemNavHistory>,
}

struct EditorState {
    editor: Entity<Editor>,
    _subscription: Subscription,
}

#[derive(Clone, Copy, Debug)]
pub enum MarkdownPreviewEvent {
    SourceEditorChanged,
    SourceFileHandleChanged,
}

enum PreviewLinkTarget {
    Heading(SharedString),
    Position { row: u32, column: u32 },
}

impl MarkdownPreviewView {
    pub(crate) fn open_preview_in_pane(
        workspace: &Workspace,
        editor: Entity<Editor>,
        pane: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        Self::activate_or_add_preview(workspace, editor, pane, true, window, cx);
    }

    pub(crate) fn open_preview_to_the_side_of_pane(
        workspace: &mut Workspace,
        editor: Entity<Editor>,
        origin_pane: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let target_pane = workspace.adjacent_pane_of(&origin_pane, window, cx);
        Self::activate_or_add_preview(workspace, editor.clone(), target_pane, false, window, cx);
        editor.focus_handle(cx).focus(window, cx);
    }

    fn activate_or_add_preview(
        workspace: &Workspace,
        editor: Entity<Editor>,
        pane: Entity<Pane>,
        activate: bool,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        if let Some(existing_view_idx) = Self::find_existing_independent_preview_item_idx(pane.read(cx), &editor, cx) {
            pane.update(cx, |pane, cx| pane.activate_item(existing_view_idx, activate, activate, window, cx));
        } else {
            let view = Self::create_markdown_view(workspace, editor, window, cx);
            pane.update(cx, |pane, cx| pane.add_item(Box::new(view), activate, activate, None, window, cx));
        }
        cx.notify();
    }

    fn find_existing_independent_preview_item_idx(pane: &Pane, editor: &Entity<Editor>, cx: &App) -> Option<usize> {
        let target_buffer = editor.read(cx).buffer().read(cx).as_singleton()?;
        let view = pane.items_of_type::<MarkdownPreviewView>().find(|view| {
            // Match by buffer entity rather than editor entity so the lookup survives
            // workspace restoration, where the preview's bound editor may differ from
            // the editor the user is currently invoking the action on even though both
            // wrap the same source buffer.
            view.read(cx).is_previewing(&target_buffer, cx)
        })?;
        pane.index_for_item(&view)
    }

    fn is_previewing(&self, buffer: &Entity<Buffer>, cx: &App) -> bool {
        self.active_editor
            .as_ref()
            .is_some_and(|state| state.editor.read(cx).buffer().read(cx).as_singleton().as_ref() == Some(buffer))
    }

    fn create_markdown_view(
        workspace: &Workspace,
        editor: Entity<Editor>,
        window: &Window,
        cx: &mut Context<Workspace>,
    ) -> Entity<MarkdownPreviewView> {
        let language_registry = Arc::clone(workspace.project().read(cx).languages());
        let workspace_handle = workspace.weak_handle();
        MarkdownPreviewView::new(editor, workspace_handle, language_registry, window, cx)
    }

    fn new(
        active_editor: Entity<Editor>,
        workspace: WeakEntity<Workspace>,
        language_registry: Arc<LanguageRegistry>,
        window: &Window,
        cx: &mut App,
    ) -> Entity<Self> {
        cx.new(|cx| {
            let markdown = cx.new(|cx| {
                Markdown::new_with_options(
                    SharedString::default(),
                    Some(language_registry),
                    None,
                    MarkdownOptions { parse_heading_slugs: true, render_metadata_blocks: true },
                    cx,
                )
            });
            let mermaid_diagrams = cx.new(MermaidDiagrams::new);
            let mut this = Self {
                active_editor: None,
                focus_handle: cx.focus_handle(),
                workspace: workspace.clone(),
                _markdown_subscription: cx.observe(&markdown, |this: &mut Self, markdown: Entity<Markdown>, cx| {
                    this.mermaid_diagrams.update(cx, |diagrams, cx| diagrams.sync(&markdown, cx));
                    this.sync_active_root_block(cx);
                    let is_parsing = markdown.read(cx).is_parsing();
                    if this.markdown_parse_pending && !is_parsing {
                        cx.emit(SearchEvent::MatchesInvalidated);
                    }
                    this.markdown_parse_pending = is_parsing;
                }),
                markdown,
                _mermaid_subscription: cx.observe(&mermaid_diagrams, |_, _, cx| cx.notify()),
                mermaid_diagrams,
                active_source_index: None,
                list_state: MarkdownListState::new(),
                image_cache: RetainAllImageCache::new(cx),
                base_directory: None,
                pending_update_task: None,
                hovered_url: None,
                markdown_parse_pending: false,
                nav_history: None,
            };

            this.set_editor(active_editor, window, cx);

            // After workspace restoration the bound editor may be an orphan that
            // wraps the right buffer but isn't the canonical Editor instance in
            // any pane. Re-binding to the workspace's editor for our buffer is
            // what restores cursor-driven scroll sync — `SelectionsChanged` only
            // fires from the editor the user actually interacts with.
            //
            // Subscribing to `workspace::Event` (rather than `observe`) keeps the
            // rebind check off the cursor-move hot path; `observe` would fire on
            // every workspace `cx.notify`.
            if let Some(workspace) = &workspace.upgrade() {
                cx.subscribe_in(workspace, window, Self::on_workspace_event).detach();
            }

            this
        })
    }

    pub fn is_markdown_path(path: impl AsRef<Path>, languages: &Arc<LanguageRegistry>) -> bool {
        languages.language_for_file_path(path.as_ref()).is_some_and(|language| language.name().as_ref() == "Markdown")
    }

    pub fn open_for_project_path(
        project_path: ProjectPath,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let open_buffer = workspace.project().update(cx, |project, cx| project.open_buffer(project_path, cx));

        cx.spawn_in(window, async move |workspace, cx| {
            let Some(buffer) = open_buffer.await.notify_workspace_async_err(workspace.clone(), cx) else {
                return;
            };
            workspace
                .update_in(cx, |workspace, window, cx| {
                    let project = workspace.project().clone();
                    let editor = cx.new(|cx| Editor::for_buffer(buffer, Some(project), window, cx));
                    let preview = Self::create_markdown_view(workspace, editor, window, cx);
                    workspace.shown_pane().update(cx, |pane, cx| {
                        pane.add_item(Box::new(preview), true, true, None, window, cx);
                    });
                })
                .ok();
        })
        .detach();
    }

    pub(crate) fn is_markdown_file(editor: &Entity<Editor>, cx: &App) -> bool {
        let buffer = editor.read(cx).buffer().read(cx);
        buffer
            .as_singleton()
            .and_then(|buffer| buffer.read(cx).language().map(|language| language.name()))
            .is_some_and(|language| language == "Markdown")
    }

    fn set_editor(&mut self, editor: Entity<Editor>, window: &Window, cx: &mut Context<Self>) {
        if let Some(active) = &self.active_editor
            && active.editor == editor
        {
            return;
        }

        let had_active_editor = self.active_editor.is_some();
        let subscription =
            cx.subscribe_in(&editor, window, |this, editor, event: &EditorEvent, window, cx| match event {
                EditorEvent::Edited { .. }
                | EditorEvent::BufferEdited(_)
                | EditorEvent::DirtyChanged
                | EditorEvent::BuffersEdited { .. } => {
                    this.update_markdown_from_active_editor(true, false, window, cx);
                }
                EditorEvent::FileHandleChanged => {
                    this.base_directory = Self::get_folder_for_active_editor(editor.read(cx), cx);
                    this.update_markdown_from_active_editor(false, false, window, cx);
                    cx.emit(MarkdownPreviewEvent::SourceFileHandleChanged);
                }
                EditorEvent::SelectionsChanged { .. } => {
                    let (selection_start, editor_is_focused) = editor.update(cx, |editor, cx| {
                        let index = Self::selected_source_index(editor, cx);
                        let focused = editor.focus_handle(cx).is_focused(window);
                        (index, focused)
                    });
                    if let Some(selection_start) = selection_start {
                        let reveal = editor_is_focused || this.focus_handle.is_focused(window);
                        this.sync_preview_to_source_index(selection_start, reveal, cx);
                        cx.notify();
                    }
                }
                // lint: expect(wildcard_match) only some variants matter here
                _ => {}
            });

        self.base_directory = Self::get_folder_for_active_editor(editor.read(cx), cx);
        self.hovered_url = None;
        self.active_editor = Some(EditorState { editor, _subscription: subscription });
        self.update_markdown_from_active_editor(false, true, window, cx);
        if had_active_editor {
            cx.emit(MarkdownPreviewEvent::SourceEditorChanged);
        }
    }

    fn on_workspace_event(
        &mut self,
        workspace: &Entity<Workspace>,
        event: &workspace::Event,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(event, workspace::Event::ItemAdded { .. } | workspace::Event::ItemRemoved { .. }) {
            return;
        }
        let candidate = self.find_canonical_editor(workspace.read(cx), cx);
        if let Some(editor) = candidate
            && self.active_editor.as_ref().is_none_or(|s| s.editor != editor)
        {
            self.set_editor(editor, window, cx);
        }
    }

    fn find_canonical_editor(&self, workspace: &Workspace, cx: &App) -> Option<Entity<Editor>> {
        let current = self.active_editor.as_ref()?.editor.clone();
        let our_buffer = current.read(cx).buffer().read(cx).as_singleton()?;
        let mut fallback = None;
        for editor in workspace.items_of_type::<Editor>(cx) {
            if editor.read(cx).buffer().read(cx).as_singleton().as_ref() != Some(&our_buffer) {
                continue;
            }
            if editor == current {
                return Some(current);
            }
            fallback.get_or_insert(editor);
        }
        fallback
    }

    fn update_markdown_from_active_editor(
        &mut self,
        wait_for_debounce: bool,
        should_reveal: bool,
        window: &Window,
        cx: &Context<Self>,
    ) {
        if let Some(state) = &self.active_editor {
            // if there is already a task to update the ui and the current task is also debounced (not high priority), do nothing
            if wait_for_debounce && self.pending_update_task.is_some() {
                return;
            }
            self.pending_update_task =
                Some(self.schedule_markdown_update(wait_for_debounce, should_reveal, state.editor.clone(), window, cx));
        }
    }

    fn schedule_markdown_update(
        &self,
        wait_for_debounce: bool,
        should_reveal_selection: bool,
        editor: Entity<Editor>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Task<Result<()>> {
        cx.spawn_in(window, async move |view, cx| {
            if wait_for_debounce {
                // Wait for the user to stop typing
                cx.background_executor().timer(REPARSE_DEBOUNCE).await;
            }

            let update = view.update(cx, |view, cx| {
                let is_active_editor =
                    view.active_editor.as_ref().is_some_and(|active_editor| active_editor.editor == editor);
                if !is_active_editor {
                    return None;
                }

                editor.update(cx, |editor, cx| {
                    let contents = editor.buffer().read(cx).as_singleton()?.read(cx).as_rope().to_string().into();
                    let selection_start = Self::selected_source_index(editor, cx)?;
                    Some((contents, selection_start))
                })
            })?;

            view.update(cx, move |view, cx| {
                if let Some((contents, selection_start)) = update {
                    view.hovered_url = None;
                    view.markdown.update(cx, |markdown, cx| {
                        markdown.reset(contents, cx);
                    });
                    view.markdown_parse_pending = view.markdown.read(cx).is_parsing();
                    view.sync_preview_to_source_index(selection_start, should_reveal_selection, cx);
                    cx.emit(SearchEvent::MatchesInvalidated);
                }
                view.pending_update_task = None;
                cx.notify();
            })
        })
    }

    fn selected_source_index(editor: &Editor, cx: &mut App) -> Option<usize> {
        let display_snapshot = editor.display_snapshot(cx);
        let source_offset = editor.selections.last::<MultiBufferOffset>(&display_snapshot).range().start;
        let buffer = editor.buffer().read(cx).as_singleton()?;
        let buffer_id = buffer.read(cx).buffer_id();
        let (buffer_snapshot, buffer_offset) =
            display_snapshot.buffer_snapshot().point_to_buffer_offset(source_offset)?;

        (buffer_snapshot.buffer_id() == buffer_id).then_some(buffer_offset.0)
    }

    fn sync_preview_to_source_index(&mut self, source_index: usize, reveal: bool, cx: &mut Context<Self>) {
        self.active_source_index = Some(source_index);
        self.sync_active_root_block(cx);
        self.markdown.update(cx, |markdown, cx| {
            if reveal {
                markdown.request_autoscroll_to_source_index(source_index, cx);
            }
        });
    }

    fn sync_active_root_block(&self, cx: &mut Context<Self>) {
        self.markdown.update(cx, |markdown, cx| {
            markdown.set_active_root_for_source_index(self.active_source_index, cx);
        });
    }

    fn navigate_to_link_target(
        &mut self,
        target: Option<PreviewLinkTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            None => {}
            Some(PreviewLinkTarget::Heading(slug)) => {
                self.markdown.update(cx, |markdown, cx| {
                    markdown.scroll_to_heading_when_parsed(slug, cx);
                });
            }
            Some(PreviewLinkTarget::Position { row, column }) => {
                let Some(editor) = self.active_editor.as_ref().map(|state| state.editor.clone()) else {
                    return;
                };
                let Some(source_index) = editor.read(cx).buffer().read(cx).as_singleton().map(|buffer| {
                    let snapshot = buffer.read(cx).snapshot();
                    let point = snapshot.point_from_external_input(row, column);
                    snapshot.point_to_offset(point)
                }) else {
                    return;
                };
                Self::change_selection_to_source_index(&editor, source_index, false, window, cx);
                self.sync_preview_to_source_index(source_index, true, cx);
            }
        }
    }

    fn change_selection_to_source_index(
        editor: &Entity<Editor>,
        source_index: usize,
        move_focus: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        editor.update(cx, |editor, cx| {
            let selection = MultiBufferOffset(source_index)..MultiBufferOffset(source_index);
            editor.change_selections(SelectionEffects::scroll(Autoscroll::center()), window, cx, |selections| {
                selections.select_ranges(vec![selection]);
            });
            if move_focus {
                window.focus(&editor.focus_handle(cx), cx);
            }
        });
    }

    /// The absolute path of the file that is currently being previewed.
    fn get_folder_for_active_editor(editor: &Editor, cx: &App) -> Option<PathBuf> {
        let file = editor.file_at(MultiBufferOffset(0), cx)?;
        let project_path = ProjectPath::from_file(file.as_ref(), cx);
        let absolute_path = editor
            .project()
            .and_then(|project| project.read(cx).absolute_path(&project_path, cx))
            .or_else(|| file.as_local().map(|file| file.abs_path(cx)))?;
        absolute_path.parent().map(Path::to_path_buf)
    }

    fn project_path_for_active_editor(editor: &Editor, cx: &App) -> Option<ProjectPath> {
        let file = editor.file_at(MultiBufferOffset(0), cx)?;
        Some(ProjectPath::from_file(file.as_ref(), cx))
    }

    fn line_scroll_amount(&self, cx: &App) -> Pixels {
        preview_font_size(cx) * BUFFER_LINE_HEIGHT
    }

    fn increase_font_size(&mut self, _: &IncreaseBufferFontSize, _: &mut Window, cx: &mut Context<Self>) {
        adjust_preview_font_size(cx, |size| size + px(1.0));
    }

    fn decrease_font_size(&mut self, _: &DecreaseBufferFontSize, _: &mut Window, cx: &mut Context<Self>) {
        adjust_preview_font_size(cx, |size| size - px(1.0));
    }

    fn reset_font_size(&mut self, _: &ResetBufferFontSize, _: &mut Window, cx: &mut Context<Self>) {
        reset_preview_font_size(cx);
    }

    fn scroll_by_amount(&self, distance: Pixels) {
        self.list_state.list().scroll_by(distance);
    }

    fn scroll_page_up(&mut self, _: &ScrollPageUp, _window: &mut Window, cx: &mut Context<Self>) {
        let viewport_height = self.list_state.list().viewport_bounds().size.height;
        if viewport_height.is_zero() {
            return;
        }

        self.scroll_by_amount(-viewport_height);
        cx.notify();
    }

    fn scroll_page_down(&mut self, _: &ScrollPageDown, _window: &mut Window, cx: &mut Context<Self>) {
        let viewport_height = self.list_state.list().viewport_bounds().size.height;
        if viewport_height.is_zero() {
            return;
        }

        self.scroll_by_amount(viewport_height);
        cx.notify();
    }

    /// Scrolls by the height of the top block, but no more than the rough
    /// equivalent of a large headline.
    fn line_scroll_height(&self, window: &Window, cx: &App) -> Pixels {
        let list = self.list_state.list();
        match list.bounds_for_item(list.logical_scroll_top().item_ix) {
            Some(bounds) => min(bounds.size.height, window.rem_size() * 2),
            None => self.line_scroll_amount(cx),
        }
    }

    fn scroll_up(&mut self, _: &ScrollUp, window: &mut Window, cx: &mut Context<Self>) {
        self.scroll_by_amount(-self.line_scroll_height(window, cx));
        cx.notify();
    }

    fn scroll_down(&mut self, _: &ScrollDown, window: &mut Window, cx: &mut Context<Self>) {
        self.scroll_by_amount(self.line_scroll_height(window, cx));
        cx.notify();
    }

    fn scroll_up_by_item(&mut self, _: &ScrollUpByItem, _window: &mut Window, cx: &mut Context<Self>) {
        let list = self.list_state.list();
        let top = list.logical_scroll_top();
        let item_ix = if top.offset_in_item > px(0.) { top.item_ix } else { top.item_ix.saturating_sub(1) };
        list.scroll_to(ListOffset { item_ix, offset_in_item: px(0.) });
        cx.notify();
    }

    fn scroll_down_by_item(&mut self, _: &ScrollDownByItem, _window: &mut Window, cx: &mut Context<Self>) {
        let list = self.list_state.list();
        list.scroll_to(ListOffset { item_ix: list.logical_scroll_top().item_ix + 1, offset_in_item: px(0.) });
        cx.notify();
    }

    fn scroll_to_top(&mut self, _: &ScrollToTop, _window: &mut Window, cx: &mut Context<Self>) {
        self.list_state.list().scroll_to(ListOffset::default());
        cx.notify();
    }

    fn scroll_to_bottom(&mut self, _: &ScrollToBottom, _window: &mut Window, cx: &mut Context<Self>) {
        self.list_state.list().scroll_to_end();
        cx.notify();
    }

    fn close_and_return_to_editor(&mut self, _: &CloseAndReturnToEditor, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.active_editor.as_ref().map(|state| state.editor.clone()) else {
            return;
        };
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let preview_id = cx.entity_id();

        window.defer(cx, move |window, cx| {
            workspace.update(cx, |workspace, cx| {
                let Some(pane) = workspace.pane_for_item_id(preview_id) else {
                    return;
                };
                if !workspace.activate_item(&editor, true, true, window, cx) {
                    workspace.add_item(pane.clone(), Box::new(editor), None, true, true, window, cx);
                }

                pane.update(cx, |pane, cx| pane.close_item_by_id(preview_id, SaveIntent::Skip, window, cx))
                    .detach_and_log_err(cx);
            });
        });
    }

    fn render_markdown_element(&self, window: &Window, cx: &Context<Self>) -> MarkdownElement {
        let active_editor = self.active_editor.as_ref().map(|state| state.editor.clone());
        let source_project_path =
            active_editor.as_ref().and_then(|editor| Self::project_path_for_active_editor(editor.read(cx), cx));

        let mut project = None;
        let mut workspace_directory = None;
        if let Some(workspace_entity) = self.workspace.upgrade() {
            let project_entity = workspace_entity.read(cx).project().clone();
            if let Some(tree) = project_entity.read(cx).worktrees(cx).next() {
                workspace_directory = Some(tree.read(cx).abs_path().to_path_buf());
            }
            project = Some(project_entity);
        }

        let mut markdown_style = preview_markdown_style(theme::theme().colors(), theme::theme().syntax(), window, cx);
        markdown_style.minimum_highlight_contrast = theme::contrast::MINIMUM_CONTRAST;

        let mut markdown_element = MarkdownElement::new(self.markdown.clone(), markdown_style)
            .input_focus_handle(self.focus_handle.clone())
            .render_code_block_with({
                let mermaid_diagrams = self.mermaid_diagrams.clone();
                move |block, style, window, cx| {
                    mermaid_diagrams.update(cx, |diagrams, cx| diagrams.render(block, style, window, cx))
                }
            })
            .virtualized(self.list_state.clone())
            .show_root_block_markers()
            .image_resolver({
                let base_directory = self.base_directory.clone();
                let image_cache = self.image_cache.clone();
                move |dest_url, cx| {
                    let path = resolve_preview_image(
                        dest_url,
                        base_directory.as_deref(),
                        workspace_directory.as_deref(),
                        project.as_ref(),
                        source_project_path.as_ref(),
                        cx,
                    )?;
                    let image_cache = image_cache.clone();
                    Some(ImageSource::from(move |window: &mut Window, cx: &mut App| {
                        image_cache.update(cx, |cache, cx| cache.load(&path, window, cx))
                    }))
                }
            })
            .on_url_click({
                let view_handle = cx.entity().downgrade();
                let workspace = self.workspace.clone();
                let base_directory = self.base_directory.clone();
                move |url, window, cx| {
                    handle_url_click(url, &view_handle, base_directory.clone(), &workspace, window, cx);
                }
            })
            .on_url_hover({
                let view_handle = cx.entity().downgrade();
                move |hovered_url, _window, cx| {
                    view_handle
                        .update(cx, |view, cx| {
                            if view.hovered_url != hovered_url {
                                view.hovered_url = hovered_url;
                                cx.notify();
                            }
                        })
                        .log_err();
                }
            });

        if let Some(active_editor) = active_editor {
            let editor_for_checkbox = active_editor.clone();
            let view_handle = cx.entity().downgrade();
            markdown_element = markdown_element
                .on_source_click(move |source_index, click_count, window, cx| {
                    if click_count == 1 {
                        Self::change_selection_to_source_index(&active_editor, source_index, false, window, cx);
                    }
                    false
                })
                .on_checkbox_toggle(move |source_range, new_checked, window, cx| {
                    Self::apply_checkbox_toggle_to_editor(&editor_for_checkbox, source_range, new_checked, cx);
                    Self::refresh_preview(view_handle.clone(), window, cx);
                });
        }

        markdown_element
    }

    fn apply_checkbox_toggle_to_editor(
        editor: &Entity<Editor>,
        source_range: Range<usize>,
        new_checked: bool,
        cx: &mut App,
    ) {
        let task_marker = if new_checked { "[x]" } else { "[ ]" };

        editor.update(cx, |editor, cx| {
            editor
                .edit([(MultiBufferOffset(source_range.start)..MultiBufferOffset(source_range.end), task_marker)], cx);
        });
    }

    fn refresh_preview(view_handle: WeakEntity<Self>, window: &Window, cx: &mut App) {
        if let Some(view) = view_handle.upgrade() {
            let preview_is_focused = view.read(cx).focus_handle.contains_focused(window, cx);
            if !preview_is_focused {
                return;
            }

            cx.update_entity(&view, |this, cx| {
                this.update_markdown_from_active_editor(false, false, window, cx);
            });
        }
    }
}

fn handle_url_click(
    url: SharedString,
    view: &WeakEntity<MarkdownPreviewView>,
    base_directory: Option<PathBuf>,
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let (path_part, fragment) = split_local_url_fragment(url.as_ref());

    if path_part.is_empty() {
        if let Some(fragment) = fragment {
            let view = view.clone();
            let slug = SharedString::from(fragment);
            window.defer(cx, move |window, cx| {
                if let Some(view) = view.upgrade() {
                    let markdown = view.read(cx).markdown.clone();
                    let active_editor = view.read(cx).active_editor.as_ref().map(|state| state.editor.clone());

                    let source_index = markdown.update(cx, |markdown, cx| markdown.scroll_to_heading(&slug, cx));

                    if let Some(source_index) = source_index
                        && let Some(editor) = active_editor
                    {
                        MarkdownPreviewView::change_selection_to_source_index(&editor, source_index, true, window, cx);
                    }
                }
            });
        }
    } else {
        open_preview_url(
            SharedString::from(path_part),
            fragment.map(SharedString::from),
            base_directory,
            Some(view.clone()),
            workspace,
            window,
            cx,
        );
    }
}

fn open_preview_url(
    url: SharedString,
    fragment: Option<SharedString>,
    base_directory: Option<PathBuf>,
    source_view: Option<WeakEntity<MarkdownPreviewView>>,
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let decoded_path = percent_encoding::percent_decode_str(&url).decode_utf8().unwrap_or_else(|_| Cow::Borrowed(&url));

    // Only `://` URLs skip local handling (a scheme check would misclassify `main.rs:2`); ambiguous links like `tel:123` are tried as files first, then fall back to the URL handler.
    if !decoded_path.contains("://") {
        let parsed_path = PathWithPosition::parse_str(&decoded_path);
        let fragment_position =
            fragment.as_deref().and_then(|fragment| fragment.strip_prefix('L')).and_then(source_position_from_fragment);

        if !window.modifiers().alt
            && workspace
                .read_with(cx, |workspace, cx| {
                    MarkdownPreviewView::is_markdown_path(&parsed_path.path, workspace.project().read(cx).languages())
                })
                .is_ok_and(|is_markdown| is_markdown)
        {
            let link_target = if let Some(row) = parsed_path.row {
                Some(PreviewLinkTarget::Position {
                    row: row.saturating_sub(1),
                    column: parsed_path.column.unwrap_or(1).saturating_sub(1),
                })
            } else if let Some((row, column)) = fragment_position {
                Some(PreviewLinkTarget::Position { row, column })
            } else {
                fragment.map(PreviewLinkTarget::Heading)
            };
            open_markdown_link_in_preview(
                parsed_path.path.to_string_lossy().into_owned(),
                link_target,
                decoded_path.into_owned(),
                base_directory,
                source_view,
                workspace,
                window,
                cx,
            );
            return;
        }

        let path_with_position = if parsed_path.row.is_some() {
            Some(decoded_path.to_string())
        } else {
            fragment_position.map(|(row, column)| {
                if column == 0 {
                    format!("{decoded_path}:{}", row + 1)
                } else {
                    format!("{decoded_path}:{}:{}", row + 1, column + 1)
                }
            })
        };

        if let Some(path_with_position) = path_with_position {
            open_preview_path_with_position(
                path_with_position,
                decoded_path.into_owned(),
                base_directory,
                workspace,
                window,
                cx,
            );
            return;
        }
    }

    if let Some(workspace) = workspace.upgrade() {
        workspace.update(cx, |workspace, cx| {
            workspace.open_url_or_file(&decoded_path, base_directory.as_deref(), window, cx);
        });
    } else {
        cx.open_url(url.as_ref());
    }
}

fn find_preview_for_buffer(
    workspace: &Workspace,
    buffer: &Entity<Buffer>,
    cx: &App,
) -> Option<Entity<MarkdownPreviewView>> {
    workspace.items_of_type::<MarkdownPreviewView>(cx).find(|view| view.read(cx).is_previewing(buffer, cx))
}

fn open_markdown_link_in_preview(
    path: String,
    link_target: Option<PreviewLinkTarget>,
    fallback_url: String,
    base_directory: Option<PathBuf>,
    source_view: Option<WeakEntity<MarkdownPreviewView>>,
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let open_target = resolve_open_target(workspace, PathMatching::Exact, &path, base_directory.as_deref(), cx);
    let workspace = workspace.clone();
    let workspace_for_error = workspace.clone();
    let task = window.spawn(cx, async move |cx| {
        let target_path = open_target.await.filter(|x| x.is_file()).map(|open_target| open_target.path().path.clone());
        let Some(abs_path) = target_path else {
            workspace.update_in(cx, |workspace, window, cx| {
                workspace.open_url_or_file(&fallback_url, base_directory.as_deref(), window, cx);
            })?;
            return anyhow::Ok(());
        };

        let project = workspace.read_with(cx, |workspace, _| workspace.project().clone())?;
        let (worktree, relative_path) = project
            .update(cx, |project, cx| project.find_or_create_worktree(abs_path, false, cx))
            .await
            .context("resolving Markdown preview link worktree")?;
        let worktree_id = worktree.read_with(cx, |worktree, _| worktree.id());
        let buffer = project
            .update(cx, |project, cx| project.open_buffer(ProjectPath { worktree_id, path: relative_path }, cx))
            .await
            .context("opening Markdown preview link buffer")?;

        workspace.update_in(cx, |workspace, window, cx| {
            if let Some(source_view) = source_view.as_ref().and_then(WeakEntity::upgrade)
                && source_view.read(cx).is_previewing(&buffer, cx)
            {
                source_view.update(cx, |view, cx| {
                    view.navigate_to_link_target(link_target, window, cx);
                });
                return;
            }

            if let Some(existing_view) = find_preview_for_buffer(workspace, &buffer, cx) {
                workspace.activate_item(&existing_view, true, true, window, cx);
                existing_view.update(cx, |view, cx| {
                    view.navigate_to_link_target(link_target, window, cx);
                });
                return;
            }

            let editor = cx.new(|cx| Editor::for_buffer(buffer, Some(workspace.project().clone()), window, cx));
            let preview = MarkdownPreviewView::create_markdown_view(workspace, editor, window, cx);
            let pane = source_view
                .as_ref()
                .and_then(WeakEntity::upgrade)
                .and_then(|view| workspace.pane_for(&view))
                .unwrap_or_else(|| workspace.shown_pane().clone());
            pane.update(cx, |pane, cx| {
                pane.add_item(Box::new(preview.clone()), true, true, None, window, cx);
            });
            preview.update(cx, |view, cx| {
                view.navigate_to_link_target(link_target, window, cx);
            });
        })?;
        anyhow::Ok(())
    });
    task.detach_and_notify_err(workspace_for_error, window, cx);
}

fn open_preview_path_with_position(
    path_with_position: String,
    fallback_path: String,
    base_directory: Option<PathBuf>,
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let open_target =
        resolve_open_target(workspace, PathMatching::Exact, &path_with_position, base_directory.as_deref(), cx);
    let workspace = workspace.clone();
    let workspace_for_error = workspace.clone();
    let task = window.spawn(cx, async move |cx| {
        let opened = if let Some(open_target) = open_target.await {
            open_resolved_target(&workspace, &open_target, cx).await.context("opening Markdown preview link")?
        } else {
            false
        };

        if !opened {
            workspace.update_in(cx, |workspace, window, cx| {
                workspace.open_url_or_file(&fallback_path, base_directory.as_deref(), window, cx);
            })?;
        }

        anyhow::Ok(())
    });
    task.detach_and_notify_err(workspace_for_error, window, cx);
}

fn resolve_preview_image(
    dest_url: &str,
    base_directory: Option<&Path>,
    workspace_directory: Option<&Path>,
    project: Option<&Entity<Project>>,
    source_project_path: Option<&ProjectPath>,
    cx: &App,
) -> Option<Arc<Path>> {
    // Remote images are not loaded: there is no HTTP client.
    if dest_url.starts_with("data:") || dest_url.starts_with("http://") || dest_url.starts_with("https://") {
        return None;
    }

    let decoded = percent_encoding::percent_decode_str(dest_url)
        .decode_utf8()
        .map_or_else(|_| dest_url.to_owned(), |x| x.into_owned());
    let workspace_relative_path = ['/', '\\'].iter().find_map(|prefix| decoded.strip_prefix(*prefix));

    if let (Some(project), Some(source_project_path)) = (project, source_project_path) {
        let project_path =
            resolve_project_path_for_preview_image(&decoded, workspace_relative_path, source_project_path, project, cx);
        if let Some(project_path) = project_path {
            let path = project.read(cx).absolute_path(&project_path, cx)?;
            return path.exists().then(|| Arc::from(path.as_path()));
        }
    }

    let path = if let (Some(stripped), Some(root)) = (workspace_relative_path, workspace_directory) {
        path::join_path(root, stripped).ok()?
    } else if Path::new(&decoded).has_root() {
        PathBuf::from(decoded)
    } else {
        path::join_path(base_directory?, decoded).ok()?
    };

    path.exists().then(|| Arc::from(path.as_path()))
}

fn resolve_project_path_for_preview_image(
    decoded_path: &str,
    workspace_relative_path: Option<&str>,
    source_project_path: &ProjectPath,
    project: &Entity<Project>,
    cx: &App,
) -> Option<ProjectPath> {
    project.read(cx).worktree_for_id(source_project_path.worktree_id, cx)?;

    if workspace_relative_path.is_none() && Path::new(decoded_path).is_absolute() {
        return project.read(cx).project_path_for_absolute_path(Path::new(decoded_path), cx);
    }

    let source_directory = source_project_path.path.parent()?;
    let path = if let Some(workspace_relative_path) = workspace_relative_path {
        RelPath::new(Path::new(workspace_relative_path)).ok()?.into_owned()
    } else {
        let joined_path = path::join_path(source_directory.as_std_path(), decoded_path).ok()?;
        RelPath::new(&joined_path).ok()?.into_owned()
    };

    Some(ProjectPath { worktree_id: source_project_path.worktree_id, path: path.into() })
}

impl Focusable for MarkdownPreviewView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<MarkdownPreviewEvent> for MarkdownPreviewView {}
impl EventEmitter<SearchEvent> for MarkdownPreviewView {}

impl Item for MarkdownPreviewView {
    type Event = MarkdownPreviewEvent;

    fn act_as_type<'a>(
        &'a self,
        type_id: TypeId,
        self_handle: &'a Entity<Self>,
        _: &'a App,
    ) -> Option<gpui::AnyEntity> {
        if type_id == TypeId::of::<Self>() {
            Some(self_handle.clone().into())
        } else if type_id == TypeId::of::<Editor>() {
            self.active_editor.as_ref().map(|state| state.editor.clone().into())
        } else {
            None
        }
    }

    /// A preview of a Git History revision keeps that commit's sidebar.
    fn side_card(&self, cx: &App) -> Option<AnyView> {
        Item::side_card(self.active_editor.as_ref()?.editor.read(cx), cx)
    }

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<Icon> {
        Some(Icon::new(icons::FILE_DOC))
    }

    fn tab_content(&self, params: TabContentParams, _window: &Window, cx: &App) -> AnyElement {
        let editor = self.active_editor.as_ref().map(|editor_state| editor_state.editor.read(cx));
        let max_title_len = params.max_title_len.unwrap_or(MAX_TAB_TITLE_LEN);

        // Like editor tabs, the title is only the file name, since `tab_content_text` can be a
        // full path for files outside the project. The directories needed to tell apart files
        // with the same name are shown in the description.
        let title = match editor {
            Some(editor) if params.truncate_title_middle => format!("Preview {}", editor.title(cx)),
            Some(editor) => format!("Preview {}", util::truncate_and_trailoff(&editor.title(cx), max_title_len)),
            None => "Markdown Preview".to_owned(),
        };
        let description = editor
            .zip(params.detail)
            .and_then(|(editor, detail)| editor.tab_description(detail, cx))
            .map(|description| util::truncate_and_trailoff(&description, max_title_len));

        h_flex()
            .gap_1()
            .when(!params.selected, |tab| tab.track_focus(&self.focus_handle))
            .when(params.truncate_title_middle, |this| this.w_full().min_w_0().overflow_hidden())
            .child(
                Label::new(title)
                    .single_line()
                    .color(params.text_color())
                    .when(params.truncate_title_middle, |this| this.truncate_middle().flex_1()),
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

    fn tab_content_text(&self, detail: usize, cx: &App) -> SharedString {
        self.active_editor.as_ref().map_or_else(
            || SharedString::from("Markdown Preview"),
            |editor_state| {
                let title = editor_state.editor.read(cx).tab_content_text(detail, cx);
                format!("Preview {title}").into()
            },
        )
    }

    // Save As writes the source file, so suggest its name rather than the tab text, which can be a
    // full path for files outside the project.
    fn suggested_filename(&self, cx: &App) -> SharedString {
        self.active_editor.as_ref().map_or_else(
            || SharedString::from("Markdown Preview"),
            |editor_state| editor_state.editor.read(cx).suggested_filename(cx),
        )
    }

    fn tab_tooltip_text(&self, cx: &App) -> Option<SharedString> {
        self.active_editor.as_ref()?.editor.read(cx).tab_tooltip_text(cx)
    }

    fn added_to_workspace(&mut self, workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = self.find_canonical_editor(workspace, cx)
            && self.active_editor.as_ref().is_none_or(|s| s.editor != editor)
        {
            self.set_editor(editor, window, cx);
        }
    }

    fn can_save(&self, cx: &App) -> bool {
        self.active_editor.as_ref().is_some_and(|editor_state| editor_state.editor.read(cx).can_save(cx))
    }

    fn can_save_as(&self, cx: &App) -> bool {
        self.active_editor.as_ref().is_some_and(|editor_state| editor_state.editor.read(cx).can_save_as(cx))
    }

    fn save(
        &mut self,
        options: SaveOptions,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.active_editor.as_ref().map_or_else(
            || Task::ready(Ok(())),
            |editor_state| editor_state.editor.update(cx, |editor, cx| editor.save(options, project, window, cx)),
        )
    }

    fn save_as(
        &mut self,
        project: Entity<Project>,
        path: ProjectPath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.active_editor.as_ref().map_or_else(
            || Task::ready(Ok(())),
            |editor_state| editor_state.editor.update(cx, |editor, cx| editor.save_as(project, path, window, cx)),
        )
    }

    fn reload(&mut self, _project: Entity<Project>, _window: &mut Window, _cx: &mut Context<Self>) -> Task<Result<()>> {
        // The preview is not the owner of the source editor's buffer, so force-closing it should not discard editor changes.
        Task::ready(Ok(()))
    }

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
        match event {
            MarkdownPreviewEvent::SourceEditorChanged | MarkdownPreviewEvent::SourceFileHandleChanged => {
                f(ItemEvent::UpdateTab);
                f(ItemEvent::UpdateActivePath);
            }
        }
    }

    fn buffer_kind(&self, _cx: &App) -> ItemBufferKind {
        ItemBufferKind::Singleton
    }

    fn as_searchable(&self, handle: &Entity<Self>, _: &App) -> Option<Box<dyn SearchableItemHandle>> {
        Some(Box::new(handle.clone()))
    }

    fn set_nav_history(&mut self, history: ItemNavHistory, _window: &mut Window, _: &mut Context<Self>) {
        self.nav_history = Some(history);
    }

    fn deactivated(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(nav_history) = self.nav_history.as_mut() {
            nav_history.push::<()>(None, None, cx);
        }
    }
}

static MARKDOWN_PREVIEW_VIEW_ACTIONS: std::sync::LazyLock<gpui::ActionTable<MarkdownPreviewView>> =
    std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<MarkdownPreviewView>::default();
        t.add(MarkdownPreviewView::scroll_page_up);
        t.add(MarkdownPreviewView::scroll_page_down);
        t.add(MarkdownPreviewView::scroll_up);
        t.add(MarkdownPreviewView::scroll_down);
        t.add(MarkdownPreviewView::scroll_up_by_item);
        t.add(MarkdownPreviewView::scroll_down_by_item);
        t.add(MarkdownPreviewView::scroll_to_top);
        t.add(MarkdownPreviewView::scroll_to_bottom);
        t.add(MarkdownPreviewView::close_and_return_to_editor);
        t.add(MarkdownPreviewView::increase_font_size);
        t.add(MarkdownPreviewView::decrease_font_size);
        t.add(MarkdownPreviewView::reset_font_size);
        t
    });

impl Render for MarkdownPreviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bg_color = theme::theme().colors().editor_background;
        let preview_font_size = preview_font_size(cx);
        let hovered_url = self.hovered_url.clone();
        div()
            .id("MarkdownPreview")
            .key_context("MarkdownPreview")
            .track_focus(&self.focus_handle(cx))
            .on_hover(cx.listener(|view, hovered, _window, cx| {
                if !hovered && view.hovered_url.take().is_some() {
                    cx.notify();
                }
            }))
            .action_table(&cx.entity(), &MARKDOWN_PREVIEW_VIEW_ACTIONS)
            .w_full()
            .flex_1()
            .min_h_0()
            .relative()
            .bg(bg_color)
            .child(WithRemSize::new(preview_font_size).size_full().child(div().size_full().child({
                // Styles each block; the vertical padding pads the list.
                let markdown_element =
                    self.render_markdown_element(window, cx).w_full().p_4().max_w(MAX_CONTENT_WIDTH).mx_auto();
                let markdown = self.markdown.clone();
                right_click_menu("markdown-preview-context-menu")
                    .size_full()
                    .trigger(move |_, _, _| markdown_element)
                    .maybe_menu(move |window, cx| {
                        let focus = window.focused(cx);
                        let markdown = markdown.read(cx);
                        let context_menu_link = markdown.context_menu_link().cloned();
                        let selected_text = markdown.context_menu_selected_text().cloned();
                        let selected_markdown = markdown.context_menu_selected_markdown().cloned();
                        if context_menu_link.is_none() && selected_text.is_none() && selected_markdown.is_none() {
                            return None;
                        }
                        Some(ContextMenu::build(window, cx, move |menu, _, _cx| {
                            menu.when_some(focus, ContextMenu::context)
                                .when_some(selected_text, |menu, text| {
                                    menu.entry("Copy", Some(Box::new(markdown::Copy)), move |_, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                                    })
                                })
                                .when_some(selected_markdown, |menu, text| {
                                    menu.entry(
                                        "Copy as Markdown",
                                        Some(Box::new(markdown::CopyAsMarkdown)),
                                        move |_, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                                        },
                                    )
                                })
                                .when_some(context_menu_link, |menu, url| {
                                    menu.entry("Copy Link", None, move |_, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(url.to_string()));
                                    })
                                })
                        }))
                    })
            })))
            .custom_scrollbars(
                Scrollbars::new(ScrollAxes::Vertical).tracked_scroll_handle(&self.list_state.list()),
                window,
                cx,
            )
            .when_some(hovered_url, |this, hovered_url| {
                this.child(
                    div()
                        .absolute()
                        .bottom_2()
                        .left_0()
                        .max_w_full()
                        .overflow_hidden()
                        .child(LinkPreview::build(hovered_url.as_ref(), cx)),
                )
            })
    }
}

impl SearchableItem for MarkdownPreviewView {
    type Match = Range<usize>;

    fn supported_options(&self) -> SearchOptions {
        SearchOptions { case: true, regex: true, replacement: false, select_all: false, find_in_results: false }
    }

    fn get_matches(&self, _window: &mut Window, cx: &mut App) -> (Vec<Self::Match>, SearchToken) {
        (self.markdown.read(cx).search_highlights().to_vec(), SearchToken::default())
    }

    fn clear_matches(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let had_highlights = !self.markdown.read(cx).search_highlights().is_empty();
        self.markdown.update(cx, |markdown, cx| {
            markdown.clear_search_highlights(cx);
        });
        if had_highlights {
            cx.emit(SearchEvent::MatchesInvalidated);
        }
    }

    fn update_matches(
        &mut self,
        matches: &[Self::Match],
        active_match_index: Option<usize>,
        _token: SearchToken,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let old_highlights = self.markdown.read(cx).search_highlights();
        let changed = old_highlights != matches;
        self.markdown.update(cx, |markdown, cx| {
            markdown.set_search_highlights(matches.to_vec(), active_match_index, cx);
        });
        if changed {
            cx.emit(SearchEvent::MatchesInvalidated);
        }
    }

    fn query_suggestion(
        &mut self,
        _seed_query_override: Option<SeedQuery>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        self.markdown.read(cx).selected_source().unwrap_or_default().to_owned()
    }

    fn activate_match(
        &mut self,
        index: usize,
        matches: &[Self::Match],
        _token: SearchToken,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(match_range) = matches.get(index) {
            let start = match_range.start;
            self.markdown.update(cx, |markdown, cx| {
                markdown.set_active_search_highlight(Some(index), cx);
                markdown.request_autoscroll_to_source_index(start, cx);
            });
        }
    }

    fn select_matches(
        &mut self,
        _matches: &[Self::Match],
        _token: SearchToken,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }

    fn replace(
        &mut self,
        _: &Self::Match,
        _: &SearchQuery,
        _token: SearchToken,
        _window: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    fn find_matches(
        &mut self,
        query: Arc<SearchQuery>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Vec<Self::Match>> {
        let markdown = self.markdown.read(cx);
        let source = markdown.source().to_string();
        let non_rendered_ranges = markdown.non_rendered_source_ranges();
        cx.background_spawn(async move { filter_non_rendered_matches(query.search_str(&source), &non_rendered_ranges) })
    }

    fn active_match_index(
        &mut self,
        direction: Direction,
        matches: &[Self::Match],
        _token: SearchToken,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        if matches.is_empty() {
            return None;
        }

        let markdown = self.markdown.read(cx);
        let current_source_index = markdown
            .active_search_highlight()
            .and_then(|i| markdown.search_highlights().get(i))
            .map(|m| m.start)
            .or(self.active_source_index)
            .unwrap_or(0);

        match direction {
            Direction::Next => matches.iter().position(|m| m.start >= current_source_index).or(Some(0)),
            Direction::Prev => matches
                .iter()
                .rposition(|m| m.start <= current_source_index)
                .or_else(|| Some(matches.len().saturating_sub(1))),
        }
    }
}

/// `non_rendered_ranges` must be sorted by start and disjoint, as returned by
/// [`Markdown::non_rendered_source_ranges`]. Matches may arrive in any order.
fn filter_non_rendered_matches(matches: Vec<Range<usize>>, non_rendered_ranges: &[Range<usize>]) -> Vec<Range<usize>> {
    matches
        .into_iter()
        .filter(|match_range| {
            let candidate = non_rendered_ranges.partition_point(|range| range.end <= match_range.start);

            !non_rendered_ranges.get(candidate).is_some_and(|range| range.start < match_range.end)
        })
        .collect()
}

impl SerializableItem for MarkdownPreviewView {
    fn serialized_item_kind() -> &'static str {
        "MarkdownPreviewView"
    }

    fn deserialize(
        project: Entity<Project>,
        workspace: WeakEntity<Workspace>,
        state: serde_json::Value,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Entity<Self>>> {
        window.spawn(cx, async move |cx| {
            let SerializedMarkdownPreview { abs_path } =
                serde_json::from_value(state).context("deserializing markdown preview state")?;

            let (worktree, relative_path) = project
                .update(cx, |project, cx| project.find_or_create_worktree(abs_path.clone(), false, cx))
                .await
                .context("Path not found")?;
            let worktree_id = worktree.read_with(cx, |worktree, _| worktree.id());

            let project_path = ProjectPath { worktree_id, path: relative_path };

            let buffer = project.update(cx, |project, cx| project.open_buffer(project_path, cx)).await?;

            cx.update(|window, cx| {
                let language_registry = Arc::clone(project.read(cx).languages());
                let editor = cx.new(|cx| Editor::for_buffer(buffer, Some(project.clone()), window, cx));
                MarkdownPreviewView::new(editor, workspace, language_registry, window, cx)
            })
        })
    }

    fn serialize(&self, workspace: &Workspace, cx: &App) -> Option<serde_json::Value> {
        let editor = self.active_editor.as_ref()?.editor.clone();
        let buffer = editor.read(cx).buffer().read(cx).as_singleton()?;
        let file = buffer.read(cx).file()?;
        let worktree_id = file.worktree_id(cx);
        let abs_path = workspace.project().read(cx).worktree_for_id(worktree_id, cx)?.read(cx).absolutize(file.path());
        serde_json::to_value(SerializedMarkdownPreview { abs_path }).log_err()
    }

    fn should_serialize(&self, event: &Self::Event) -> bool {
        matches!(event, MarkdownPreviewEvent::SourceEditorChanged | MarkdownPreviewEvent::SourceFileHandleChanged)
    }
}

/// What `.ed/workspace.json` keeps for a markdown preview tab.
#[derive(serde::Serialize, serde::Deserialize)]
struct SerializedMarkdownPreview {
    abs_path: PathBuf,
}

#[cfg(test)]
mod tests {
    use language::LanguageConfig;

    use super::*;

    #[test]
    fn is_markdown_path_goes_by_the_registered_language() {
        let languages = Arc::new(LanguageRegistry::new());
        for (name, suffix) in [("Markdown", "md"), ("Rust", "rs")] {
            let config = format!(
                "name = \"{name}\"\npath_suffixes = [\"{suffix}\"]\nauto_indent_using_last_non_empty_line = true"
            );
            languages.register_language(LanguageConfig::from_toml(&config).unwrap(), None, None);
        }
        assert!(MarkdownPreviewView::is_markdown_path("docs/README.md", &languages));
        assert!(!MarkdownPreviewView::is_markdown_path("src/main.rs", &languages));
        assert!(!MarkdownPreviewView::is_markdown_path("Makefile", &languages));
    }
}
