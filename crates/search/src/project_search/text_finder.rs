use std::mem;
use std::ops::Range;
use std::sync::atomic::Ordering;

use editor::Editor;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::Subscription;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui::actions;
use language::Buffer;
use picker::Picker;
use project::ProjectPath;
use project::search::SearchResult;
use text::Anchor;
use workspace::ItemHandle;
use workspace::ModalView;
use workspace::Workspace;
use workspace::pane::SplitDown;
use workspace::pane::SplitLeft;
use workspace::pane::SplitRight;
use workspace::pane::SplitUp;
use workspace::searchable::SeedQuery;

use crate::project_search;

mod delegate;
mod render;
use delegate::Delegate;
use delegate::matches_to_multibuffer;
use gpui_util::ResultExt as _;
use workspace::WorkspaceActions;

use crate::ProjectSearchView;
use crate::project_search::QuerySeed;
use crate::project_search::text_finder::delegate::PopulateProjectSearch;

actions!(
    text_finder,
    [
        /// Opens the Project Search Picker.
        pub Toggle,
        pub ToProjectSearch,
        pub Fold,
        pub Unfold,
        pub ToggleFoldAll
    ]
);

pub(crate) struct TextFinder {
    picker: Entity<Picker<Delegate>>,
    _subscription: Subscription,
}

pub(crate) fn init(workspace_actions: &mut WorkspaceActions) {
    TextFinder::register(workspace_actions);
}

impl TextFinder {
    fn register(workspace_actions: &mut WorkspaceActions) {
        workspace_actions.register_action(|workspace, _: &Toggle, window, cx| {
            let Some(text_picker) = workspace.active_modal::<Self>(cx) else {
                let seed_query = Self::seed_query(workspace, window, cx);
                Self::open(seed_query, window, cx).detach();
                return;
            };

            text_picker.update(cx, |text_picker, cx| {
                text_picker.picker.update(cx, |picker, cx| {
                    picker.cycle_selection(window, cx);
                });
            });
        });
    }

    pub(crate) fn open_from_project_search<T: 'static>(
        project_search_view: Entity<ProjectSearchView>,
        window: &Window,
        cx: &Context<T>,
    ) -> Task<()> {
        let project_search_item_id = project_search_view.entity_id();
        cx.spawn_in(window, async move |_, cx| {
            let workspace = project_search_view.read_with(cx, |view, _| WeakEntity::clone(&view.workspace));
            let delegate = Delegate::new_from_project_search(project_search_view, cx).await;
            workspace
                .update_in(cx, |workspace, window, cx| {
                    remove_project_search_tab(project_search_item_id, workspace, window, cx);
                    workspace.toggle_modal(window, cx, |window, cx| Self::new(delegate, None, window, cx));
                })
                .ok();
        })
    }

    /// Carries over the current results and any in-progress search stream instead
    /// of re-running the search.
    fn switch_to_project_search(&mut self, _: &ToProjectSearch, window: &mut Window, cx: &mut Context<Self>) {
        let picker = Entity::clone(&self.picker);
        let workspace = self.weak_workspace(cx);

        let connected_task = self.take_search_task(cx);
        let project_search_view = self.project_search_view(cx);
        let query = picker.read(cx).delegate.active_query.clone();
        let search_options = picker.read(cx).delegate.search_options;

        cx.spawn_in(window, async move |this, cx| {
            let search_stream = connected_task.unwrap_or(Task::ready(None)).await;
            let matches = picker.update(cx, |picker, _| mem::take(&mut picker.delegate.matches));

            project_search_view
                .update_in(cx, |view, window, cx| {
                    view.adopt_text_finder_state(search_options, query, window, cx);
                })
                .log_err();

            this.update(cx, |_, cx| cx.emit(DismissEvent)).log_err();
            workspace
                .update_in(cx, |workspace, window, cx| {
                    workspace.add_item_to_active_pane(
                        Box::new(project_search_view.clone()),
                        None,
                        true, // focus item
                        window,
                        cx,
                    );
                })
                .log_err();

            if matches!(
                matches_to_multibuffer(&project_search_view, &matches, cx).await,
                PopulateProjectSearch::SupersededByNewSearch
            ) {
                return;
            }

            if let Some(stream) = search_stream {
                project_search_view.update(cx, |view, cx| {
                    view.entity.update(cx, |search, cx| search.hook_up_ongoing_search(stream, cx));
                });
            }
        })
        .detach();
    }

    fn split_left(&mut self, _: &SplitLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.open_in_split(workspace::SplitDirection::Left, window, cx);
    }

    fn split_right(&mut self, _: &SplitRight, window: &mut Window, cx: &mut Context<Self>) {
        self.open_in_split(workspace::SplitDirection::Right, window, cx);
    }

    fn split_up(&mut self, _: &SplitUp, window: &mut Window, cx: &mut Context<Self>) {
        self.open_in_split(workspace::SplitDirection::Up, window, cx);
    }

    fn split_down(&mut self, _: &SplitDown, window: &mut Window, cx: &mut Context<Self>) {
        self.open_in_split(workspace::SplitDirection::Down, window, cx);
    }

    fn fold(&mut self, _: &Fold, _window: &mut Window, cx: &mut Context<Self>) {
        self.picker.update(cx, |picker, cx| {
            picker.delegate.set_selected_group_collapsed(true, cx);
        });
    }

    fn unfold(&mut self, _: &Unfold, _window: &mut Window, cx: &mut Context<Self>) {
        self.picker.update(cx, |picker, cx| {
            picker.delegate.set_selected_group_collapsed(false, cx);
        });
    }

    fn toggle_fold_all(&mut self, _: &ToggleFoldAll, _window: &mut Window, cx: &mut Context<Self>) {
        self.picker.update(cx, |picker, cx| {
            picker.delegate.toggle_all_collapsed(cx);
        });
    }

    fn open_in_split(&self, direction: workspace::SplitDirection, window: &mut Window, cx: &mut Context<Self>) {
        self.picker.update(cx, |picker, cx| {
            picker.delegate.open_in_split(direction, window, cx);
        });
    }

    fn weak_workspace(&self, cx: &App) -> WeakEntity<Workspace> {
        WeakEntity::clone(&self.picker.read(cx).delegate.project_search_view.read(cx).workspace)
    }

    fn take_search_task(&self, cx: &mut App) -> Option<Task<Option<project::SearchResults<SearchResult>>>> {
        self.picker.read(cx).delegate.text_finder_turning_into_project_search.store(true, Ordering::Relaxed);
        self.picker.update(cx, |p, _| p.delegate.in_progress_search.take_connected())
    }

    /// Guess the query the user probably wants for pre-populating the search input.
    fn seed_query(workspace: &Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> Option<QuerySeed> {
        Self::active_item_query(workspace, window, cx)
    }

    /// The focused pane's item is tried before the active center item, so the selection made
    /// last, next to the focus, wins; the center item still seeds when the focused one can't.
    fn active_item_query(workspace: &Workspace, window: &mut Window, cx: &mut Context<Workspace>) -> Option<QuerySeed> {
        let focused_item = workspace.focused_pane(window, cx).read(cx).active_item();
        let active_item = workspace.active_item(cx).filter(|active| match &focused_item {
            Some(focused) => focused.item_id() != active.item_id(),
            None => true,
        });

        focused_item
            .into_iter()
            .chain(active_item)
            .find_map(|item| Self::item_query(workspace, item.as_ref(), window, cx))
    }

    /// Only an explicit selection seeds, not the word under the cursor: confirming a match
    /// moves the cursor onto it, so seeding from it on reopen would clobber the search.
    fn item_query(
        workspace: &Workspace,
        item: &dyn ItemHandle,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Option<QuerySeed> {
        if let Some(project_search) = item.downcast::<ProjectSearchView>() {
            let query = project_search.read(cx).search_query_text(cx);
            if !query.is_empty() {
                return Some(QuerySeed::Query(query));
            }
        }

        if let Some(query) = project_search::buffer_search_query(workspace, item, cx) {
            return Some(QuerySeed::Query(query));
        }

        if let Some(searchable_item) = item.to_searchable_item_handle(cx) {
            let query = searchable_item.query_suggestion(Some(SeedQuery::Selection), window, cx);
            if !query.is_empty() {
                return Some(QuerySeed::Text(query));
            }
        }

        None
    }

    fn open(seed_query: Option<QuerySeed>, window: &Window, cx: &Context<Workspace>) -> Task<()> {
        cx.spawn_in(window, async move |workspace, cx| {
            let Ok(delegate_task) =
                workspace.update_in(cx, |workspace, window, cx| Delegate::new(workspace, window, cx))
            else {
                return;
            };

            let delegate = delegate_task.await;
            workspace
                .update_in(cx, |workspace, window, cx| {
                    workspace.toggle_modal(window, cx, |window, cx| Self::new(delegate, seed_query, window, cx));
                })
                .ok();
        })
    }

    fn new(delegate: Delegate, seed_query: Option<QuerySeed>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query_editor = cx.new(|cx| Editor::single_line(window, cx));
        let picker = cx.new(|cx| Picker::list_with_query_editor(delegate, query_editor.clone(), window, cx));
        let picker_weak = picker.downgrade();
        let picker_focus_handle = picker.focus_handle(cx);
        picker.update(cx, |picker, cx| {
            picker.delegate.focus_handle = picker_focus_handle.clone();
            picker.delegate.query_editor = Some(query_editor);
            picker.delegate.hook_up_any_ongoing_search(picker_weak, cx);
            if let Some(seed_query) = seed_query {
                let query = seed_query.into_query(picker.delegate.search_options);
                picker.set_query(&query, window, cx);
                picker.select_query(window, cx);
            }
            picker.delegate.adjust_query_regex_language(cx);
        });
        let subscription = cx.subscribe(&picker, |_, _, _: &DismissEvent, cx| {
            cx.emit(DismissEvent);
        });

        Self { picker, _subscription: subscription }
    }

    fn project_search_view(&self, cx: &App) -> Entity<ProjectSearchView> {
        Entity::clone(&self.picker.read(cx).delegate.project_search_view)
    }
}

fn remove_project_search_tab(
    project_search_item_id: gpui::EntityId,
    workspace: &Workspace,
    window: &mut Window,
    cx: &mut Context<'_, Workspace>,
) {
    if let Some(pane) = workspace.pane_for_item_id(project_search_item_id) {
        pane.update(cx, |pane, cx| {
            pane.remove_item(project_search_item_id, false, false, window, cx);
        });
    }
}

impl ModalView for TextFinder {}

impl EventEmitter<DismissEvent> for TextFinder {}

impl Focusable for TextFinder {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.read(cx).focus_handle(cx)
    }
}

#[derive(Clone)]
pub(crate) struct SearchMatch {
    path: ProjectPath,
    buffer: Entity<Buffer>,
    anchor_range: Range<Anchor>,
    range: Range<usize>,
    match_start_byte_column: u32,
    line_number: u32,
}
