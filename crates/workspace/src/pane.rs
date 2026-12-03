use std::any::Any;
use std::cmp;
use std::collections::BTreeSet;
use std::collections::VecDeque;
use std::fmt;
use std::iter;
use std::mem;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use actions::command_palette::Toggle;
use actions::editor::RevealInFileManager;
use actions::menu;
use anyhow::Result;
use gpui::Action;
use gpui::ActionTable;
use gpui::AnyElement;
use gpui::AnyView;
use gpui::App;
use gpui::AppContext as _;
use gpui::AsyncWindowContext;
use gpui::Axis;
use gpui::Bounds;
use gpui::ClickEvent;
use gpui::ClipboardItem;
use gpui::Context;
use gpui::DefiniteLength;
use gpui::Div;
use gpui::DragMoveEvent;
use gpui::Element as _;
use gpui::ElementId;
use gpui::Entity;
use gpui::EntityId;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::FocusOutEvent;
use gpui::Focusable;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::KeyContext;
use gpui::MouseButton;
use gpui::NavigationDirection;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::Point;
use gpui::PromptLevel;
use gpui::Render;
use gpui::RenderOnce as _;
use gpui::ScrollHandle;
use gpui::Stateful;
use gpui::StatefulInteractiveElement as _;
use gpui::StyleRefinement;
use gpui::Styled;
use gpui::Subscription;
use gpui::Task;
use gpui::TaskExt as _;
use gpui::WeakEntity;
use gpui::WeakFocusHandle;
use gpui::Window;
use gpui::actions;
use gpui::div;
use gpui::px;
use gpui::relative;
use gpui_util::ResultExt as _;
use icons::SvgIcon;
use itertools::Itertools as _;
use language::WorktreeId;
use parking_lot::Mutex;
use project::DirectoryLister;
use project::Project;
use project::ProjectPath;
use project::git_store::GitStoreEvent;
use project::git_store::RepositoryEvent;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use theme::ThemeColors;
use ui::Button;
use ui::ButtonCommon as _;
use ui::ButtonSize;
use ui::ButtonStyle;
use ui::Clickable as _;
use ui::Color;
use ui::ContextMenu;
use ui::ContextMenuEntry;
use ui::ContextMenuItem;
use ui::DynamicSpacing;
use ui::FixedWidth as _;
use ui::Icon;
use ui::IconButton;
use ui::IconButtonShape;
use ui::IconSize;
use ui::Indicator;
use ui::KeyBinding;
use ui::StyledExt as _;
use ui::Tab;
use ui::TabBar;
use ui::TabPosition;
use ui::TabStyle;
use ui::Toggleable as _;
use ui::Tooltip;
use ui::VisibleOnHover as _;
use ui::font;
use ui::h_flex;
use ui::right_click_menu;
use ui::utils;
use ui::v_flex;
use util::disambiguate;
use util::markdown::MarkdownInlineCode;
use util::truncate_and_remove_front;
use worktree::ProjectEntryId;

use crate::CloseWindow;
use crate::CopyPath;
use crate::CopyRelativePath;
use crate::NewFile;
use crate::Open;
use crate::OpenInTerminal;
use crate::OpenTerminal;
use crate::ToggleFinder;
use crate::ToggleZoom;
use crate::Workspace;
use crate::ZoomIn;
use crate::ZoomOut;
use crate::invalid_item_view::InvalidItemView;
use crate::item::Item;
use crate::item::ItemBufferKind;
use crate::item::ItemHandle;
use crate::item::ProjectItemKind;
use crate::item::SaveOptions;
use crate::item::TabContentParams;
use crate::item::TabTooltipContent;
use crate::item::WeakItemHandle;
// lint: expect(module_cycle)
use crate::item_registry::WorkspaceItemBuilder;
use crate::notifications::NotifyResultExt as _;
// lint: expect(module_cycle)
use crate::preview;
use crate::toolbar::Toolbar;

/// A selected entry in e.g. project panel.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SelectedEntry {
    pub worktree_id: WorktreeId,
    pub entry_id: ProjectEntryId,
}

/// A group of selected entries from project panel.
#[derive(Debug)]
pub struct DraggedSelection {
    pub active_selection: SelectedEntry,
    pub marked_selections: Arc<[SelectedEntry]>,
}

impl DraggedSelection {
    pub fn items<'a>(&'a self) -> Box<dyn Iterator<Item = &'a SelectedEntry> + 'a> {
        if self.marked_selections.contains(&self.active_selection) {
            Box::new(self.marked_selections.iter())
        } else {
            Box::new(iter::once(&self.active_selection))
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SaveIntent {
    /// write all files (even if unchanged)
    /// prompt before overwriting on-disk changes.
    Save,
    /// same as Save, but always formats regardless of the format_on_save setting.
    FormatAndSave,
    /// same as Save, but without auto formatting.
    SaveWithoutFormat,
    /// write any files that have local changes
    /// prompt before overwriting on-disk changes.
    SaveAll,
    /// always prompt for a new path.
    SaveAs,
    /// prompt "you have unsaved changes" before writing.
    Close,
    /// write all dirty files, don't prompt on conflict.
    Overwrite,
    /// skip all save-related behavior.
    Skip,
}

/// Asks before closing `items`, which still run a process. Resolves to false
/// if the user cancels.
pub(crate) async fn confirm_close_running_items(
    items: &[Box<dyn ItemHandle>],
    cx: &mut AsyncWindowContext,
) -> Result<bool> {
    if items.is_empty() {
        return Ok(true);
    }
    let answer = cx.update(|window, cx| {
        let detail = items.iter().map(|item| item.tab_content_text(0, cx)).join("\n");
        window.prompt(PromptLevel::Warning, RUNNING_PROCESS_MESSAGE, Some(&detail), &["Close", "Cancel"])
    })?;
    Ok(answer.await == Ok(0))
}

const RUNNING_PROCESS_MESSAGE: &str = "A process is still running in the following terminals. Close them anyway?";

/// Activates a specific item in the pane by its index.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ActivateItem(pub usize);
gpui::action!(pane, ActivateItem, no_build);

/// Closes the currently active item in the pane.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct CloseActiveItem {
    pub save_intent: Option<SaveIntent>,
    pub close_pinned: bool,
}
gpui::action!(pane, CloseActiveItem);

/// Closes all inactive items in the pane.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct CloseOtherItems {
    pub save_intent: Option<SaveIntent>,
    pub close_pinned: bool,
}
gpui::action!(pane, CloseOtherItems);

/// Closes all multibuffers in the pane.
#[derive(Clone, PartialEq, Eq, Default)]
struct CloseMultibufferItems {
    save_intent: Option<SaveIntent>,
    close_pinned: bool,
}
gpui::action!(pane, CloseMultibufferItems);

/// Closes all items in the pane.
#[derive(Clone, PartialEq, Eq, Default)]
pub(crate) struct CloseAllItems {
    pub(crate) save_intent: Option<SaveIntent>,
    pub(crate) close_pinned: bool,
}
gpui::action!(pane, CloseAllItems);

/// Closes all items to the right of the current item.
#[derive(Clone, PartialEq, Eq, Default)]
struct CloseItemsToTheRight {
    close_pinned: bool,
}
gpui::action!(pane, CloseItemsToTheRight);

/// Closes all items to the left of the current item.
#[derive(Clone, PartialEq, Eq, Default)]
struct CloseItemsToTheLeft {
    close_pinned: bool,
}
gpui::action!(pane, CloseItemsToTheLeft);

/// Reveals the current item in the project panel.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct RevealInProjectPanel {
    entry_id: Option<u64>,
}
gpui::action!(pane, RevealInProjectPanel);

/// Opens the search interface with the specified configuration.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct DeploySearch {
    pub replace_enabled: bool,
    pub included_files: Option<String>,
    pub excluded_files: Option<String>,
    pub query: Option<String>,
    pub regex: Option<bool>,
    pub case_sensitive: Option<bool>,
    pub whole_word: Option<bool>,
    pub include_ignored: Option<bool>,
}
gpui::action!(pane, DeploySearch);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SplitMode {
    /// Move the active tab into a new pane. A lone tab stays and an empty pane
    /// opens on the other side; terminals open a new shell beside it instead.
    #[default]
    MovePane,
    /// Open an empty pane; terminals open a new shell in the active one's folder.
    EmptyPane,
}

/// Splits the pane to the left.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct SplitLeft {
    mode: SplitMode,
}
gpui::action!(pane, SplitLeft);

/// Splits the pane to the right.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct SplitRight {
    mode: SplitMode,
}
gpui::action!(pane, SplitRight);

/// Splits the pane upward.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct SplitUp {
    mode: SplitMode,
}
gpui::action!(pane, SplitUp);

/// Splits the pane downward.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct SplitDown {
    mode: SplitMode,
}
gpui::action!(pane, SplitDown);

/// Splits the pane horizontally.
#[derive(Clone, PartialEq, Eq, Default)]
struct SplitHorizontal {
    mode: SplitMode,
}
gpui::action!(pane, SplitHorizontal);

/// Splits the pane vertically.
#[derive(Clone, PartialEq, Eq, Default)]
struct SplitVertical {
    mode: SplitMode,
}
gpui::action!(pane, SplitVertical);

/// Activates the previous item in the pane.
#[derive(Clone, PartialEq, Eq)]
pub struct ActivatePreviousItem {
    /// Whether to wrap from the first item to the last item.
    pub(crate) wrap_around: bool,
}
gpui::action!(pane, ActivatePreviousItem);

impl Default for ActivatePreviousItem {
    fn default() -> Self {
        Self { wrap_around: true }
    }
}

/// Activates the next item in the pane.
#[derive(Clone, PartialEq, Eq)]
pub struct ActivateNextItem {
    /// Whether to wrap from the last item to the first item.
    pub(crate) wrap_around: bool,
}
gpui::action!(pane, ActivateNextItem);

impl Default for ActivateNextItem {
    fn default() -> Self {
        Self { wrap_around: true }
    }
}

actions!(
    pane,
    [
        /// Activates the last item in the pane.
        pub ActivateLastItem,
        /// Switches to the alternate file.
        AlternateFile,
        /// Navigates back in the tag stack.
        GoToOlderTag,
        /// Navigates forward in the tag stack.
        GoToNewerTag,
        /// Joins this pane into the next pane.
        JoinIntoNext,
        /// Joins all panes into one.
        JoinAll,
        /// Reopens the most recently closed item.
        pub ReopenClosedItem,
        /// Swaps the current item with the one to the left.
        pub SwapItemLeft,
        /// Swaps the current item with the one to the right.
        pub SwapItemRight,
        /// Toggles preview mode for the current tab.
        TogglePreviewTab,
        /// Toggles pin status for the current tab.
        TogglePinTab,
        /// Unpins all tabs in the pane.
        UnpinAllTabs,
    ]
);

const MAX_NAVIGATION_HISTORY_LEN: usize = 1024;
const TAB_DROP_MARKER_WIDTH: Pixels = px(2.);
/// Size of the split drop targets on a pane's edges, as a fraction of its smaller dimension.
const DROP_TARGET_SIZE: f32 = 0.2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TabDropSide {
    Before,
    After,
}

/// Splitting a pane with its own only tab would just move the pane, so it offers no split zones.
const fn drags_out_only_tab(from_this_pane: bool, items_len: usize) -> bool {
    from_this_pane && items_len <= 1
}

/// Which side of the tab at `ix` a drop lands on; `dragged_ix` is the dragged tab's index when it
/// comes from the same pane. `None` when the tab would stay where it is.
fn tab_drop_side(dragged_ix: Option<usize>, ix: usize) -> Option<TabDropSide> {
    match dragged_ix.map(|dragged_ix| dragged_ix.cmp(&ix)) {
        None | Some(cmp::Ordering::Greater) => Some(TabDropSide::Before),
        Some(cmp::Ordering::Less) => Some(TabDropSide::After),
        Some(cmp::Ordering::Equal) => None,
    }
}

pub enum Event {
    AddItem { item: Box<dyn ItemHandle> },
    ActivateItem { local: bool, focus_changed: bool },
    Remove { focus_on_pane: Option<Entity<Pane>> },
    RemovedItem { item: Box<dyn ItemHandle> },
    Split { direction: SplitDirection, mode: SplitMode },
    ItemPinned,
    ItemUnpinned,
    JoinAll,
    JoinIntoNext,
    ChangeItemTitle,
    Focus,
    ZoomIn,
    ZoomOut,
    UserSavedItem { item: Box<dyn WeakItemHandle>, save_intent: SaveIntent },
}

impl fmt::Debug for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Event::AddItem { item } => f.debug_struct("AddItem").field("item", &item.item_id()).finish(),
            Event::ActivateItem { local, .. } => f.debug_struct("ActivateItem").field("local", local).finish(),
            Event::Remove { .. } => f.write_str("Remove"),
            Event::RemovedItem { item } => f.debug_struct("RemovedItem").field("item", &item.item_id()).finish(),
            Event::Split { direction, mode } => {
                f.debug_struct("Split").field("direction", direction).field("mode", mode).finish()
            }
            Event::JoinAll => f.write_str("JoinAll"),
            Event::JoinIntoNext => f.write_str("JoinIntoNext"),
            Event::ChangeItemTitle => f.write_str("ChangeItemTitle"),
            Event::Focus => f.write_str("Focus"),
            Event::ZoomIn => f.write_str("ZoomIn"),
            Event::ZoomOut => f.write_str("ZoomOut"),
            Event::UserSavedItem { item, save_intent } => {
                f.debug_struct("UserSavedItem").field("item", &item.id()).field("save_intent", save_intent).finish()
            }
            Event::ItemPinned => f.write_str("ItemPinned"),
            Event::ItemUnpinned => f.write_str("ItemUnpinned"),
        }
    }
}

/// A container for 0 to many items that are open in the workspace.
/// Treats all items uniformly via the [`ItemHandle`] trait, whether it's an editor, search results multibuffer, terminal or something else,
/// responsible for managing item tabs, focus and zoom states and drag and drop features.
/// Can be split, see `PaneGroup` for more details.
pub struct Pane {
    #[allow(clippy::type_complexity)]
    alternate_file_items: (Option<Box<dyn WeakItemHandle>>, Option<Box<dyn WeakItemHandle>>),
    focus_handle: FocusHandle,
    items: Vec<Box<dyn ItemHandle>>,
    activation_history: Vec<ActivationHistoryEntry>,
    next_activation_timestamp: Arc<AtomicUsize>,
    zoomed: bool,
    was_focused: bool,
    active_item_index: usize,
    preview_item_id: Option<EntityId>,
    last_focus_handle_by_item: FxHashMap<EntityId, WeakFocusHandle>,
    nav_history: NavHistory,
    toolbar: Entity<Toolbar>,
    pub(crate) workspace: WeakEntity<Workspace>,
    project: WeakEntity<Project>,
    drag_split_direction: Option<SplitDirection>,
    #[allow(clippy::type_complexity)]
    can_drop_predicate: Option<Arc<dyn Fn(&dyn Any, &mut Window, &mut App) -> bool>>,
    #[allow(clippy::type_complexity)]
    can_split_predicate: Option<Arc<dyn Fn(&mut Self, &dyn Any, &mut Window, &mut Context<Self>) -> bool>>,
    can_toggle_zoom: bool,
    tab_style: TabStyle,
    #[allow(clippy::type_complexity)]
    render_tab_bar_buttons:
        Rc<dyn Fn(&mut Pane, &mut Window, &mut Context<Pane>) -> (Option<AnyElement>, Option<AnyElement>)>,
    #[allow(clippy::type_complexity)]
    render_tab_bar: Rc<dyn Fn(&mut Pane, &mut Window, &mut Context<Pane>) -> AnyElement>,
    /// Window chrome the workspace puts at the start of this pane's tab bar
    /// (traffic light room, project name, back/forward), if this is the pane
    /// whose tab bar starts the window's top row.
    tab_bar_header: Option<AnyView>,
    /// Whether the tab bar is part of the window's top row, so its empty space
    /// moves the window like a titlebar.
    tab_bar_is_titlebar: bool,
    /// Room kept at the start of the tab bar for the part of the window header
    /// that overhangs a narrow sidebar, so tabs never slide under it.
    tab_bar_header_room: Pixels,
    _subscriptions: Vec<Subscription>,
    tab_bar: Entity<TabBarView>,
    tab_bar_scroll_handle: ScrollHandle,
    /// This is set to true if a user scroll has occurred more recently than a system scroll
    /// We want to suppress certain system scrolls when the user has intentionally scrolled.
    suppress_scroll: bool,
    double_click_dispatch_action: Box<dyn Action>,
    save_modals_spawned: FxHashSet<EntityId>,
    empty_pane_hints: EmptyPaneHints,
    /// Every tab is read-only, so the tab menu leaves out entries about
    /// saving or editing.
    read_only_tabs: bool,
    /// Whether the active item had a preview at the last render; the preview actions' condition.
    has_preview: bool,
    pinned_tab_count: usize,
    zoom_out_on_close: bool,
    /// If a certain project item wants to get recreated with specific data, it can persist its data before the recreation here.
    pub project_item_restoration_data: FxHashMap<ProjectItemKind, Box<dyn Any + Send>>,
}

pub(crate) struct ActivationHistoryEntry {
    pub(crate) entity_id: EntityId,
    pub(crate) timestamp: usize,
}

#[derive(Clone)]
pub struct ItemNavHistory {
    history: NavHistory,
    item: Arc<dyn WeakItemHandle>,
}

#[derive(Clone)]
pub struct NavHistory(Arc<Mutex<NavHistoryState>>);

#[derive(Clone)]
struct NavHistoryState {
    mode: NavigationMode,
    backward_stack: VecDeque<NavigationEntry>,
    forward_stack: VecDeque<NavigationEntry>,
    closed_stack: VecDeque<NavigationEntry>,
    tag_stack: VecDeque<TagStackEntry>,
    tag_stack_pos: usize,
    paths_by_item: FxHashMap<EntityId, (ProjectPath, Option<PathBuf>)>,
    workspace: WeakEntity<Workspace>,
    next_timestamp: Arc<AtomicUsize>,
    /// The preview tab of every pane sharing this history.
    preview_item_ids: FxHashSet<EntityId>,
}

#[derive(Debug, Default, Copy, Clone)]
pub(crate) enum NavigationMode {
    #[default]
    Normal,
    GoingBack,
    GoingForward,
    ClosingItem,
    ReopeningClosedItem,
    Disabled,
}

#[derive(Debug, Default, Copy, Clone)]
pub(crate) enum TagNavigationMode {
    #[default]
    Older,
    Newer,
}

#[derive(Clone)]
pub struct NavigationEntry {
    pub(crate) item: Arc<dyn WeakItemHandle + Send + Sync>,
    pub(crate) data: Option<Arc<dyn Any + Send + Sync>>,
    pub(crate) timestamp: usize,
    pub(crate) is_preview: bool,
    /// Row position for Neovim-style deduplication. When set, entries with the
    /// same item and row are considered duplicates and deduplicated.
    row: Option<u32>,
}

#[derive(Clone)]
struct TagStackEntry {
    origin: NavigationEntry,
    target: NavigationEntry,
}

#[derive(Clone)]
pub struct DraggedTab {
    pub pane: Entity<Pane>,
    pub(crate) item: Box<dyn ItemHandle>,
    pub ix: usize,
    detail: usize,
    is_active: bool,
}

impl EventEmitter<Event> for Pane {}

enum Side {
    Left,
    Right,
}

#[derive(Copy, Clone)]
enum PinOperation {
    Pin,
    Unpin,
}

impl Pane {
    #[allow(clippy::type_complexity)]
    pub fn new(
        workspace: WeakEntity<Workspace>,
        project: Entity<Project>,
        next_timestamp: Arc<AtomicUsize>,
        can_drop_predicate: Option<Arc<dyn Fn(&dyn Any, &mut Window, &mut App) -> bool + 'static>>,
        double_click_dispatch_action: Box<dyn Action>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();

        let toolbar = cx.new(|_| Toolbar::new());
        let pane = cx.weak_entity();
        let tab_bar = cx.new(|cx| TabBarView::new(pane, &project, cx));
        let subscriptions = vec![
            cx.observe(&toolbar, |_, _, cx| cx.notify()),
            cx.observe_self(|pane, cx| pane.tab_bar.update(cx, |_, cx| cx.notify())),
            cx.on_focus(&focus_handle, window, Pane::focus_in),
            cx.on_focus_in(&focus_handle, window, Pane::focus_in),
            cx.on_focus_out(&focus_handle, window, Pane::focus_out),
        ];

        Self {
            alternate_file_items: (None, None),
            focus_handle,
            items: Vec::new(),
            activation_history: Vec::new(),
            next_activation_timestamp: Arc::clone(&next_timestamp),
            was_focused: false,
            zoomed: false,
            active_item_index: 0,
            preview_item_id: None,
            last_focus_handle_by_item: FxHashMap::default(),
            nav_history: NavHistory::new(workspace.clone(), next_timestamp),
            toolbar,
            tab_bar,
            tab_bar_scroll_handle: ScrollHandle::new(),
            suppress_scroll: false,
            drag_split_direction: None,
            workspace,
            project: project.downgrade(),
            can_drop_predicate,
            can_split_predicate: None,
            can_toggle_zoom: true,
            tab_style: TabStyle::Folder,
            render_tab_bar_buttons: Rc::new(default_render_tab_bar_buttons),
            render_tab_bar: Rc::new(Self::render_tab_bar),
            tab_bar_header: None,
            tab_bar_is_titlebar: false,
            tab_bar_header_room: px(0.),
            _subscriptions: subscriptions,
            double_click_dispatch_action,
            save_modals_spawned: FxHashSet::default(),
            empty_pane_hints: EmptyPaneHints::Files,
            read_only_tabs: false,
            has_preview: false,
            pinned_tab_count: 0,
            zoom_out_on_close: true,
            project_item_restoration_data: FxHashMap::default(),
        }
    }

    fn alternate_file(&mut self, _: &AlternateFile, window: &mut Window, cx: &mut Context<Pane>) {
        let (_, alternative) = &self.alternate_file_items;
        if let Some(alternative) = alternative {
            let existing = self.items().find_position(|item| item.item_id() == alternative.id());
            if let Some((ix, _)) = existing {
                self.activate_item(ix, true, true, window, cx);
            } else if let Some(upgraded) = alternative.upgrade() {
                self.add_item(upgraded, true, true, None, window, cx);
            }
        }
    }

    pub(crate) fn track_alternate_file_items(&mut self) {
        if let Some(item) = self.active_item().map(|item| item.downgrade_item()) {
            let (current, _) = &self.alternate_file_items;
            match current {
                Some(current) => {
                    if current.id() != item.id() {
                        self.alternate_file_items = (Some(item), self.alternate_file_items.0.take());
                    }
                }
                None => {
                    self.alternate_file_items = (Some(item), None);
                }
            }
        }
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        // We not only check whether our focus handle contains focus, but also
        // whether the active item might have focus, because we might have just activated an item
        // that hasn't rendered yet.
        // Before the next render, we might transfer focus
        // to the item, and `focus_handle.contains_focus` returns false because the `active_item`
        // is not hooked up to us in the dispatch tree.
        self.focus_handle.contains_focused(window, cx)
            || self.active_item().is_some_and(|item| item.item_focus_handle(cx).contains_focused(window, cx))
    }

    fn focus_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.was_focused {
            self.was_focused = true;
            self.update_history(self.active_item_index);
            if !self.suppress_scroll && self.items.get(self.active_item_index).is_some() {
                self.update_active_tab(self.active_item_index);
            }
            cx.emit(Event::Focus);
            cx.notify();
        }

        if let Some(active_item) = self.active_item() {
            if self.focus_handle.is_focused(window) {
                // Schedule a redraw next frame, so that the focus changes below take effect
                cx.on_next_frame(window, |_, _, cx| {
                    cx.notify();
                });

                // Pane was focused directly. We need to either focus a view inside the active item,
                // or focus the active item itself
                if let Some(weak_last_focus_handle) = self.last_focus_handle_by_item.get(&active_item.item_id())
                    && let Some(focus_handle) = weak_last_focus_handle.upgrade()
                {
                    focus_handle.focus(window, cx);
                    return;
                }

                active_item.item_focus_handle(cx).focus(window, cx);
            } else if let Some(focused) = window.focused(cx) {
                self.last_focus_handle_by_item.insert(active_item.item_id(), focused.downgrade());
            }
        }
    }

    fn focus_out(&mut self, _event: FocusOutEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.was_focused = false;
        cx.notify();
    }

    pub const fn active_item_index(&self) -> usize {
        self.active_item_index
    }

    pub(crate) const fn is_active_item_pinned(&self) -> bool {
        self.is_tab_pinned(self.active_item_index)
    }

    pub(crate) fn activation_history(&self) -> &[ActivationHistoryEntry] {
        &self.activation_history
    }

    /// Sets the window chrome at the start of the tab bar, whether the tab bar
    /// is part of the window's top row, and the room kept before the tabs for
    /// a window header overhanging the sidebar. Redraws only when one changes.
    pub(crate) fn set_tab_bar_chrome(
        &mut self,
        header: Option<AnyView>,
        is_titlebar: bool,
        header_room: Pixels,
        cx: &mut Context<Self>,
    ) {
        let header_changed =
            self.tab_bar_header.as_ref().map(AnyView::entity_id) != header.as_ref().map(AnyView::entity_id);
        if header_changed || self.tab_bar_is_titlebar != is_titlebar || self.tab_bar_header_room != header_room {
            self.tab_bar_header = header;
            self.tab_bar_is_titlebar = is_titlebar;
            self.tab_bar_header_room = header_room;
            cx.notify();
        }
    }

    /// The tab bar, re-rendered only when the pane or the tab bar itself notifies
    /// rather than with every frame of the active item.
    fn cached_tab_bar(&self, cx: &App) -> impl IntoElement + use<> {
        self.tab_bar.clone().cached(StyleRefinement::default().flex_none().w_full().h(Tab::container_height(cx)))
    }

    /// Puts the header room before `tab_bar`. The room moves the window like
    /// the rest of a top-row tab bar's empty space.
    fn with_tab_bar_header_room(&self, tab_bar: AnyElement) -> AnyElement {
        if self.tab_bar_header_room <= px(0.) {
            return tab_bar;
        }
        // Stretched to the tab bar's height.
        div()
            .flex()
            .flex_none()
            .w_full()
            .child(utils::window_drag_area(div().id("tab-bar-header-room")).flex_none().w(self.tab_bar_header_room))
            .child(div().flex_1().min_w_0().child(tab_bar))
            .into_any_element()
    }

    /// Height of everything above the card: the tab bar, plus the gap above it
    /// that a tab bar in the window's top row keeps from the window edge.
    pub(crate) fn tab_strip_height(&self, cx: &App) -> Pixels {
        tab_strip_height(self.tab_style != TabStyle::Pill, self.tab_bar_is_titlebar, Tab::container_height(cx))
    }

    /// Pill tabs sit inside the card instead of on the chrome above it.
    pub const fn set_tab_style(&mut self, tab_style: TabStyle) {
        self.tab_style = tab_style;
    }

    #[allow(clippy::type_complexity)]
    pub fn set_can_split(
        &mut self,
        can_split_predicate: Option<
            Arc<dyn Fn(&mut Self, &dyn Any, &mut Window, &mut Context<Self>) -> bool + 'static>,
        >,
    ) {
        self.can_split_predicate = can_split_predicate;
    }

    pub fn set_render_tab_bar_buttons<F>(&mut self, cx: &mut Context<Self>, render: F)
    where
        F: 'static + Fn(&mut Pane, &mut Window, &mut Context<Pane>) -> (Option<AnyElement>, Option<AnyElement>),
    {
        self.render_tab_bar_buttons = Rc::new(render);
        cx.notify();
    }

    pub fn nav_history_for_item<T: Item>(&self, item: &Entity<T>) -> ItemNavHistory {
        ItemNavHistory { history: self.nav_history.clone(), item: Arc::new(item.downgrade()) }
    }

    pub(crate) const fn nav_history(&self) -> &NavHistory {
        &self.nav_history
    }

    pub const fn nav_history_mut(&mut self) -> &mut NavHistory {
        &mut self.nav_history
    }

    /// Makes the pane record into `history`, shared with the workspace's other content panes.
    pub(crate) fn set_nav_history(&mut self, history: NavHistory) {
        self.nav_history = history;
    }

    pub fn disable_history(&mut self) {
        self.nav_history.disable();
    }

    pub fn enable_history(&mut self) {
        self.nav_history.enable();
    }

    fn go_to_older_tag(&mut self, _: &GoToOlderTag, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(workspace) = self.workspace.upgrade() {
            window.defer(cx, move |window, cx| {
                workspace.update(cx, |workspace, cx| {
                    // lint: expect(module_cycle)
                    workspace.navigate_tag_history(TagNavigationMode::Older, window, cx).detach_and_log_err(cx);
                });
            });
        }
    }

    fn go_to_newer_tag(&mut self, _: &GoToNewerTag, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(workspace) = self.workspace.upgrade() {
            window.defer(cx, move |window, cx| {
                workspace.update(cx, |workspace, cx| {
                    // lint: expect(module_cycle)
                    workspace.navigate_tag_history(TagNavigationMode::Newer, window, cx).detach_and_log_err(cx);
                });
            });
        }
    }

    const fn preview_item_id(&self) -> Option<EntityId> {
        self.preview_item_id
    }

    fn preview_item(&self) -> Option<Box<dyn ItemHandle>> {
        self.preview_item_id.and_then(|id| self.items.iter().find(|item| item.item_id() == id)).cloned()
    }

    fn preview_item_idx(&self) -> Option<usize> {
        if let Some(preview_item_id) = self.preview_item_id {
            self.items.iter().position(|item| item.item_id() == preview_item_id)
        } else {
            None
        }
    }

    pub fn is_active_preview_item(&self, item_id: EntityId) -> bool {
        self.preview_item_id == Some(item_id)
    }

    /// Promotes the item with the given ID to not be a preview item.
    /// This does nothing if it wasn't already a preview item.
    pub fn unpreview_item_if_preview(&mut self, item_id: EntityId) {
        if self.is_active_preview_item(item_id) {
            self.nav_history.set_preview_item(self.preview_item_id.take(), None);
        }
    }

    /// Marks the item with the given ID as the preview item.
    ///
    /// The old preview item (if there was one) is closed and its index is returned.
    pub(crate) fn replace_preview_item_id(
        &mut self,
        item_id: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        let idx = self.close_current_preview_item(window, cx);
        self.set_preview_item_id(Some(item_id));
        idx
    }

    /// Marks the item with the given ID as the preview item.
    ///
    /// This is a low-level method. Prefer `unpreview_item_if_preview()` or `set_new_preview_item()`.
    pub(crate) fn set_preview_item_id(&mut self, item_id: Option<EntityId>) {
        let old_item_id = mem::replace(&mut self.preview_item_id, item_id);
        self.nav_history.set_preview_item(old_item_id, item_id);
    }

    pub(crate) const fn set_read_only_tabs(&mut self, read_only_tabs: bool) {
        self.read_only_tabs = read_only_tabs;
    }

    /// Should only be used when deserializing a pane.
    pub(crate) const fn set_pinned_count(&mut self, count: usize) {
        self.pinned_tab_count = count;
    }

    pub(crate) const fn pinned_count(&self) -> usize {
        self.pinned_tab_count
    }

    pub(crate) fn handle_item_edit(&mut self, item_id: EntityId, cx: &App) {
        if let Some(preview_item) = self.preview_item()
            && preview_item.item_id() == item_id
            && !preview_item.preserve_preview(cx)
        {
            self.unpreview_item_if_preview(item_id);
        }
    }

    pub(crate) fn open_item(
        &mut self,
        project_entry_id: Option<ProjectEntryId>,
        project_path: ProjectPath,
        focus_item: bool,
        allow_preview: bool,
        activate: bool,
        suggested_position: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
        // lint: expect(module_cycle)
        build_item: WorkspaceItemBuilder,
    ) -> Box<dyn ItemHandle> {
        let mut existing_item = None;
        if let Some(project_entry_id) = project_entry_id {
            for (index, item) in self.items.iter().enumerate() {
                if item.buffer_kind(cx) == ItemBufferKind::Singleton
                    && item.project_entry_ids(cx).as_slice() == [project_entry_id]
                {
                    let item = item.boxed_clone();
                    existing_item = Some((index, item));
                    break;
                }
            }
        } else {
            for (index, item) in self.items.iter().enumerate() {
                if item.buffer_kind(cx) == ItemBufferKind::Singleton
                    && item.project_path(cx).as_ref() == Some(&project_path)
                {
                    let item = item.boxed_clone();
                    existing_item = Some((index, item));
                    break;
                }
            }
        }

        let preview_was_active = self.preview_item_idx() == Some(self.active_item_index);

        let set_up_existing_item = |index: usize, pane: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
            if !allow_preview && let Some(item) = pane.items.get(index) {
                pane.unpreview_item_if_preview(item.item_id());
            }
            if activate {
                pane.activate_item(index, focus_item, focus_item, window, cx);
            }
        };
        let set_up_new_item = |new_item: Box<dyn ItemHandle>,
                               destination_index: Option<usize>,
                               pane: &mut Self,
                               window: &mut Window,
                               cx: &mut Context<Self>| {
            let new_item_id = new_item.item_id();

            if allow_preview && preview_was_active {
                pane.set_preview_item_id(Some(new_item_id));
            }

            pane.add_item_inner(new_item, true, focus_item, activate, destination_index, window, cx);

            if allow_preview && !preview_was_active {
                pane.set_preview_item_id(Some(new_item_id));
            }
        };

        if let Some((index, existing_item)) = existing_item {
            set_up_existing_item(index, self, window, cx);
            existing_item
        } else {
            // If the item is being opened as preview and we have an existing preview tab,
            // open the new item in the position of the existing preview tab.
            let destination_index =
                if allow_preview { self.close_current_preview_item(window, cx) } else { suggested_position };

            let new_item = build_item(self, window, cx);
            // A special case that won't ever get a `project_entry_id` but has to be deduplicated nonetheless.
            if let Some(invalid_buffer_view) = new_item.downcast::<InvalidItemView>() {
                let mut already_open_view = None;
                let mut views_to_close = FxHashSet::default();
                for existing_error_view in self
                    .items_of_type::<InvalidItemView>()
                    .filter(|item| item.read(cx).abs_path == invalid_buffer_view.read(cx).abs_path)
                {
                    if already_open_view.is_none()
                        && existing_error_view.read(cx).error == invalid_buffer_view.read(cx).error
                    {
                        already_open_view = Some(existing_error_view);
                    } else {
                        views_to_close.insert(existing_error_view.item_id());
                    }
                }

                let resulting_item = if let Some(already_open_view) = already_open_view {
                    if let Some(index) = self.index_for_item_id(already_open_view.item_id()) {
                        set_up_existing_item(index, self, window, cx);
                    }
                    Box::new(already_open_view) as Box<_>
                } else {
                    set_up_new_item(new_item.clone(), destination_index, self, window, cx);
                    new_item
                };

                self.close_items(window, cx, SaveIntent::Skip, &|existing_item| {
                    views_to_close.contains(&existing_item)
                })
                .detach();

                resulting_item
            } else {
                set_up_new_item(new_item.clone(), destination_index, self, window, cx);
                new_item
            }
        }
    }

    fn close_current_preview_item(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<usize> {
        let item_idx = self.preview_item_idx()?;
        let id = self.preview_item_id()?;
        self.preview_item_id = None;

        let prev_active_item_index = self.active_item_index;
        self.remove_item(id, false, false, window, cx);
        self.active_item_index = prev_active_item_index;
        if item_idx < prev_active_item_index {
            self.active_item_index -= 1;
        }
        self.nav_history.set_preview_item(Some(id), None);

        (item_idx < self.items.len()).then_some(item_idx)
    }

    fn add_item_inner(
        &mut self,
        item: Box<dyn ItemHandle>,
        activate_pane: bool,
        focus_item: bool,
        activate: bool,
        destination_index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut replaces_existing_item_in_pane = false;

        if item.buffer_kind(cx) == ItemBufferKind::Singleton
            && let Some(&entry_id) = item.project_entry_ids(cx).first()
        {
            let Some(project) = self.project.upgrade() else {
                return;
            };

            let project = project.read(cx);
            if let Some(project_path) = project.path_for_entry(entry_id, cx) {
                let abs_path = project.absolute_path(&project_path, cx);
                self.nav_history.0.lock().paths_by_item.insert(item.item_id(), (project_path, abs_path));
            }
        }
        // If no destination index is specified, add or move the item after the
        // active item (or at the start of tab bar, if the active item is pinned)
        let mut insertion_index = {
            cmp::min(
                if let Some(destination_index) = destination_index {
                    destination_index
                } else {
                    cmp::max(self.active_item_index + 1, self.pinned_count())
                },
                self.items.len(),
            )
        };

        // Does the item already exist?
        let project_entry_id = if item.buffer_kind(cx) == ItemBufferKind::Singleton {
            item.project_entry_ids(cx).first().copied()
        } else {
            None
        };

        let existing_item_index = self.items.iter().position(|existing_item| {
            if existing_item.item_id() == item.item_id() {
                true
            } else if existing_item.buffer_kind(cx) == ItemBufferKind::Singleton {
                existing_item
                    .project_entry_ids(cx)
                    .first()
                    .is_some_and(|existing_entry_id| Some(existing_entry_id) == project_entry_id.as_ref())
            } else {
                false
            }
        });
        if let Some(existing_item_index) = existing_item_index {
            // If the item already exists, move it to the desired destination and activate it

            if existing_item_index != insertion_index {
                let existing_item_is_active = existing_item_index == self.active_item_index;

                // If the caller didn't specify a destination and the added item is already
                // the active one, don't move it
                if existing_item_is_active && destination_index.is_none() {
                    insertion_index = existing_item_index;
                } else {
                    let removed_item = self.items.remove(existing_item_index);
                    if existing_item_index < self.active_item_index {
                        self.active_item_index -= 1;
                    }
                    insertion_index = insertion_index.min(self.items.len());

                    self.items.insert(insertion_index, item.clone());

                    if existing_item_is_active {
                        self.active_item_index = insertion_index;
                    } else if insertion_index <= self.active_item_index {
                        self.active_item_index += 1;
                    }

                    if removed_item.item_id() != item.item_id() {
                        replaces_existing_item_in_pane = true;
                    }
                }

                cx.notify();
            }

            if activate {
                self.activate_item(insertion_index, activate_pane, focus_item, window, cx);
            }
        } else {
            self.items.insert(insertion_index, item.clone());
            cx.notify();

            if activate {
                if insertion_index <= self.active_item_index && self.preview_item_idx() != Some(self.active_item_index)
                {
                    self.active_item_index += 1;
                }

                self.activate_item(insertion_index, activate_pane, focus_item, window, cx);
            }
        }

        // Only new or replacing items count as added: listeners such as markdown auto preview would otherwise treat
        // reordering a tab as a fresh open.
        if existing_item_index.is_none() || replaces_existing_item_in_pane {
            cx.emit(Event::AddItem { item });
        }
    }

    pub fn add_item(
        &mut self,
        item: Box<dyn ItemHandle>,
        activate_pane: bool,
        focus_item: bool,
        destination_index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_item_inner(item, activate_pane, focus_item, true, destination_index, window, cx);
    }

    pub fn items_len(&self) -> usize {
        self.items.len()
    }

    pub fn items(&self) -> impl DoubleEndedIterator<Item = &Box<dyn ItemHandle>> {
        self.items.iter()
    }

    pub fn items_of_type<T: Render>(&self) -> impl '_ + Iterator<Item = Entity<T>> {
        self.items.iter().filter_map(|item| item.to_any_view().downcast().ok())
    }

    pub fn active_item(&self) -> Option<Box<dyn ItemHandle>> {
        self.items.get(self.active_item_index).cloned()
    }

    fn active_item_id(&self) -> EntityId {
        self.items[self.active_item_index].item_id()
    }

    pub(crate) fn pixel_position_of_cursor(&self, cx: &App) -> Option<Point<Pixels>> {
        self.items.get(self.active_item_index)?.pixel_position_of_cursor(cx)
    }

    pub(crate) fn item_for_entry(&self, entry_id: ProjectEntryId, cx: &App) -> Option<Box<dyn ItemHandle>> {
        self.items.iter().find_map(|item| {
            (item.buffer_kind(cx) == ItemBufferKind::Singleton && (item.project_entry_ids(cx).as_slice() == [entry_id]))
                .then(|| item.boxed_clone())
        })
    }

    pub(crate) fn item_for_path(&self, project_path: ProjectPath, cx: &App) -> Option<Box<dyn ItemHandle>> {
        self.items.iter().find_map(move |item| {
            (item.buffer_kind(cx) == ItemBufferKind::Singleton
                && (item.project_path(cx).as_slice() == [project_path.clone()]))
            .then(|| item.boxed_clone())
        })
    }

    pub fn index_for_item(&self, item: &dyn ItemHandle) -> Option<usize> {
        self.index_for_item_id(item.item_id())
    }

    fn index_for_item_id(&self, item_id: EntityId) -> Option<usize> {
        self.items.iter().position(|i| i.item_id() == item_id)
    }

    pub fn item_for_index(&self, ix: usize) -> Option<&dyn ItemHandle> {
        self.items.get(ix).map(AsRef::as_ref)
    }

    fn toggle_zoom(&mut self, _: &ToggleZoom, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_toggle_zoom {
            cx.propagate();
        } else if self.zoomed {
            cx.emit(Event::ZoomOut);
        } else if !self.items.is_empty() {
            if !self.focus_handle.contains_focused(window, cx) {
                cx.focus_self(window);
            }
            cx.emit(Event::ZoomIn);
        }
    }

    fn zoom_in(&mut self, _: &ZoomIn, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_toggle_zoom {
            cx.propagate();
        } else if !self.zoomed && !self.items.is_empty() {
            if !self.focus_handle.contains_focused(window, cx) {
                cx.focus_self(window);
            }
            cx.emit(Event::ZoomIn);
        }
    }

    fn zoom_out(&mut self, _: &ZoomOut, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_toggle_zoom {
            cx.propagate();
        } else if self.zoomed {
            cx.emit(Event::ZoomOut);
        }
    }

    pub fn activate_item(
        &mut self,
        index: usize,
        activate_pane: bool,
        focus_item: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use NavigationMode::GoingBack;
        use NavigationMode::GoingForward;
        if index < self.items.len() {
            let prev_active_item_ix = mem::replace(&mut self.active_item_index, index);
            if (prev_active_item_ix != self.active_item_index
                || matches!(self.nav_history.mode(), GoingBack | GoingForward))
                && let Some(prev_item) = self.items.get(prev_active_item_ix)
            {
                prev_item.deactivated(window, cx);
            }
            self.update_history(index);
            self.update_toolbar(window, cx);
            self.update_status_bar(window, cx);

            if focus_item {
                self.focus_active_item(window, cx);
            }

            cx.emit(Event::ActivateItem { local: activate_pane, focus_changed: focus_item });

            self.update_active_tab(index);
            cx.notify();
        }
    }

    fn update_active_tab(&mut self, index: usize) {
        if !self.is_tab_pinned(index) {
            self.suppress_scroll = false;
            self.tab_bar_scroll_handle.scroll_to_item(index - self.pinned_tab_count);
        }
    }

    fn update_history(&mut self, index: usize) {
        if let Some(newly_active_item) = self.items.get(index) {
            self.activation_history.retain(|entry| entry.entity_id != newly_active_item.item_id());
            self.activation_history.push(ActivationHistoryEntry {
                entity_id: newly_active_item.item_id(),
                timestamp: self.next_activation_timestamp.fetch_add(1, Ordering::SeqCst),
            });
        }
    }

    fn activate_previous_item(&mut self, action: &ActivatePreviousItem, window: &mut Window, cx: &mut Context<Self>) {
        let mut index = self.active_item_index;
        if index > 0 {
            index -= 1;
        } else if action.wrap_around && !self.items.is_empty() {
            index = self.items.len() - 1;
        }
        self.activate_item(index, true, true, window, cx);
    }

    fn activate_next_item(&mut self, action: &ActivateNextItem, window: &mut Window, cx: &mut Context<Self>) {
        let mut index = self.active_item_index;
        if index + 1 < self.items.len() {
            index += 1;
        } else if action.wrap_around {
            index = 0;
        }
        self.activate_item(index, true, true, window, cx);
    }

    fn swap_item_left(&mut self, _: &SwapItemLeft, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.active_item_index;
        if index == 0 {
            return;
        }

        self.items.swap(index, index - 1);
        self.activate_item(index - 1, true, true, window, cx);
    }

    fn swap_item_right(&mut self, _: &SwapItemRight, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.active_item_index;
        if index + 1 >= self.items.len() {
            return;
        }

        self.items.swap(index, index + 1);
        self.activate_item(index + 1, true, true, window, cx);
    }

    fn activate_last_item(&mut self, _: &ActivateLastItem, window: &mut Window, cx: &mut Context<Self>) {
        let index = self.items.len().saturating_sub(1);
        self.activate_item(index, true, true, window, cx);
    }

    pub(crate) fn close_active_item(
        &mut self,
        action: &CloseActiveItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        if self.items.is_empty() {
            window.dispatch_action(Box::new(CloseWindow), cx);

            return Task::ready(Ok(()));
        }
        if self.is_tab_pinned(self.active_item_index) && !action.close_pinned {
            // Activate any non-pinned tab in same pane
            let non_pinned_tab_index =
                self.items().enumerate().find(|(index, _item)| !self.is_tab_pinned(*index)).map(|(index, _item)| index);
            if let Some(index) = non_pinned_tab_index {
                self.activate_item(index, false, false, window, cx);
                return Task::ready(Ok(()));
            }

            // Activate any non-pinned tab in different pane
            let current_pane = cx.entity();
            cx.defer_in(window, move |this, window, cx| {
                this.workspace
                    .update(cx, |workspace, cx| {
                        // lint: expect(module_cycle)
                        let panes = workspace.center.panes();
                        let pane_with_unpinned_tab = panes.iter().find(|pane| {
                            if **pane == &current_pane {
                                return false;
                            }
                            pane.read(cx).has_unpinned_tabs()
                        });
                        if let Some(pane) = pane_with_unpinned_tab {
                            pane.update(cx, |pane, cx| pane.activate_unpinned_tab(window, cx));
                        }
                    })
                    .ok();
            });

            return Task::ready(Ok(()));
        }

        let active_item_id = self.active_item_id();

        self.close_item_by_id(active_item_id, action.save_intent.unwrap_or(SaveIntent::Close), window, cx)
    }

    pub fn close_item_by_id(
        &mut self,
        item_id_to_close: EntityId,
        save_intent: SaveIntent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.close_items(window, cx, save_intent, &move |view_id| view_id == item_id_to_close)
    }

    pub(crate) fn close_items_for_project_path(
        &self,
        project_path: &ProjectPath,
        save_intent: SaveIntent,
        close_pinned: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Task<Result<()>> {
        let pinned_item_ids = self.pinned_item_ids();
        let matching_item_ids: Vec<_> = self
            .items()
            .filter(|item| item.single_file_project_path(cx).as_ref() == Some(project_path))
            .map(|item| item.item_id())
            .collect();
        self.close_items(window, cx, save_intent, &move |item_id| {
            matching_item_ids.contains(&item_id) && (close_pinned || !pinned_item_ids.contains(&item_id))
        })
    }

    pub(crate) fn close_other_items(
        &mut self,
        action: &CloseOtherItems,
        target_item_id: Option<EntityId>,
        window: &Window,
        cx: &Context<Self>,
    ) -> Task<Result<()>> {
        if self.items.is_empty() {
            return Task::ready(Ok(()));
        }

        let active_item_id = match target_item_id {
            Some(result) => result,
            None => self.active_item_id(),
        };

        self.unpreview_item_if_preview(active_item_id);

        let pinned_item_ids = self.pinned_item_ids();

        self.close_items(window, cx, action.save_intent.unwrap_or(SaveIntent::Close), &move |item_id| {
            item_id != active_item_id && (action.close_pinned || !pinned_item_ids.contains(&item_id))
        })
    }

    fn close_multibuffer_items(
        &self,
        action: &CloseMultibufferItems,
        window: &Window,
        cx: &Context<Self>,
    ) -> Task<Result<()>> {
        if self.items.is_empty() {
            return Task::ready(Ok(()));
        }

        let pinned_item_ids = self.pinned_item_ids();
        let multibuffer_items = self.multibuffer_item_ids(cx);

        self.close_items(window, cx, action.save_intent.unwrap_or(SaveIntent::Close), &move |item_id| {
            (action.close_pinned || !pinned_item_ids.contains(&item_id)) && multibuffer_items.contains(&item_id)
        })
    }

    fn close_items_to_the_left_by_id(
        &self,
        item_id: Option<EntityId>,
        action: &CloseItemsToTheLeft,
        window: &Window,
        cx: &Context<Self>,
    ) -> Task<Result<()>> {
        self.close_items_to_the_side_by_id(item_id, Side::Left, action.close_pinned, window, cx)
    }

    fn close_items_to_the_right_by_id(
        &self,
        item_id: Option<EntityId>,
        action: &CloseItemsToTheRight,
        window: &Window,
        cx: &Context<Self>,
    ) -> Task<Result<()>> {
        self.close_items_to_the_side_by_id(item_id, Side::Right, action.close_pinned, window, cx)
    }

    fn close_items_to_the_side_by_id(
        &self,
        item_id: Option<EntityId>,
        side: Side,
        close_pinned: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> Task<Result<()>> {
        if self.items.is_empty() {
            return Task::ready(Ok(()));
        }

        let item_id = item_id.unwrap_or_else(|| self.active_item_id());
        let to_the_side_item_ids = self.to_the_side_item_ids(item_id, side);
        let pinned_item_ids = self.pinned_item_ids();

        self.close_items(window, cx, SaveIntent::Close, &move |item_id| {
            to_the_side_item_ids.contains(&item_id) && (close_pinned || !pinned_item_ids.contains(&item_id))
        })
    }

    pub(crate) fn close_all_items(
        &self,
        action: &CloseAllItems,
        window: &Window,
        cx: &Context<Self>,
    ) -> Task<Result<()>> {
        if self.items.is_empty() {
            return Task::ready(Ok(()));
        }

        let pinned_item_ids = self.pinned_item_ids();

        self.close_items(window, cx, action.save_intent.unwrap_or(SaveIntent::Close), &|item_id| {
            action.close_pinned || !pinned_item_ids.contains(&item_id)
        })
    }

    // Usually when you close an item that has unsaved changes, we prompt you to
    // save it. That said, if you still have the buffer open in a different pane
    // we can close this one without fear of losing data.
    pub fn skip_save_on_close(item: &dyn ItemHandle, workspace: &Workspace, cx: &App) -> bool {
        let mut dirty_project_item_ids = Vec::new();
        item.for_each_project_item(cx, &mut |project_item_id, project_item| {
            if project_item.is_dirty() {
                dirty_project_item_ids.push(project_item_id);
            }
        });
        if dirty_project_item_ids.is_empty() {
            return !(item.buffer_kind(cx) == ItemBufferKind::Singleton && item.is_dirty(cx));
        }

        for open_item in workspace.items(cx) {
            if open_item.item_id() == item.item_id() {
                continue;
            }
            if open_item.buffer_kind(cx) != ItemBufferKind::Singleton {
                continue;
            }
            let other_project_item_ids = open_item.project_item_model_ids(cx);
            dirty_project_item_ids.retain(|id| !other_project_item_ids.contains(id));
        }
        dirty_project_item_ids.is_empty()
    }

    pub(super) fn file_names_for_prompt(items: &mut dyn Iterator<Item = &Box<dyn ItemHandle>>, cx: &App) -> String {
        let mut file_names = BTreeSet::default();
        for item in items {
            item.for_each_project_item(cx, &mut |_, project_item| {
                if !project_item.is_dirty() {
                    return;
                }
                let filename =
                    project_item.project_path(cx).and_then(|path| path.path.file_name().map(ToOwned::to_owned));
                file_names.insert(filename.unwrap_or_else(|| "untitled".to_owned()));
            });
        }
        if file_names.len() > 6 {
            format!("{}\n.. and {} more", file_names.iter().take(5).join("\n"), file_names.len() - 5)
        } else {
            file_names.into_iter().join("\n")
        }
    }

    fn close_items(
        &self,
        window: &Window,
        cx: &Context<Pane>,
        mut save_intent: SaveIntent,
        should_close: &dyn Fn(EntityId) -> bool,
    ) -> Task<Result<()>> {
        // Find the items to close.
        let mut items_to_close = Vec::new();
        for item in &self.items {
            if should_close(item.item_id()) && !item.is_permanent(cx) {
                items_to_close.push(item.boxed_clone());
            }
        }

        let active_item_id = self.active_item().map(|item| item.item_id());

        items_to_close.sort_by_key(|item| {
            let path = item.project_path(cx);
            // Put the currently active item at the end, because if the currently active item is not closed last
            // closing the currently active item will cause the focus to switch to another item
            // This will cause ed to expand the content of the currently active item
            //
            // Beyond that sort in order of project path, with untitled files and multibuffers coming last.
            (active_item_id == Some(item.item_id()), path.is_none(), path)
        });

        let workspace = self.workspace.clone();
        let Some(project) = self.project.upgrade() else {
            return Task::ready(Ok(()));
        };
        cx.spawn_in(window, async move |pane, cx| {
            if save_intent == SaveIntent::Close {
                let running_items = cx.update(|_, cx| {
                    items_to_close
                        .iter()
                        .filter(|item| item.has_running_process(cx))
                        .map(|item| item.boxed_clone())
                        .collect::<Vec<_>>()
                })?;
                if !confirm_close_running_items(&running_items, cx).await? {
                    return Ok(());
                }
            }

            let dirty_items = workspace.update(cx, |workspace, cx| {
                items_to_close
                    .iter()
                    .filter(|item| item.is_dirty(cx) && !Self::skip_save_on_close(item.as_ref(), workspace, cx))
                    .map(|item| item.boxed_clone())
                    .collect::<Vec<_>>()
            })?;

            if save_intent == SaveIntent::Close && dirty_items.len() > 1 {
                let answer = pane.update_in(cx, |_, window, cx| {
                    let detail = Self::file_names_for_prompt(&mut dirty_items.iter(), cx);
                    window.prompt(
                        PromptLevel::Warning,
                        "Do you want to save changes to the following files?",
                        Some(&detail),
                        &["Save all", "Discard all", "Cancel"],
                    )
                })?;
                match answer.await {
                    Ok(0) => save_intent = SaveIntent::SaveAll,
                    Ok(1) => save_intent = SaveIntent::Skip,
                    Ok(2) => return Ok(()),
                    _ => {}
                }
            }

            for item_to_close in items_to_close {
                let mut should_close = true;
                let mut should_save = true;
                if save_intent == SaveIntent::Close {
                    workspace.update(cx, |workspace, cx| {
                        if Self::skip_save_on_close(item_to_close.as_ref(), workspace, cx) {
                            should_save = false;
                        }
                    })?;
                }

                if should_save {
                    let Some(pane_handle) = pane.upgrade() else {
                        return Ok(());
                    };
                    match Self::save_item(project.clone(), pane_handle, &*item_to_close, save_intent, cx).await {
                        Ok(success) => {
                            if !success {
                                should_close = false;
                            }
                        }
                        Err(err) => {
                            let answer = pane.update_in(cx, |_, window, cx| {
                                let detail = Self::file_names_for_prompt(&mut iter::once(&item_to_close), cx);
                                window.prompt(
                                    PromptLevel::Warning,
                                    &format!("Unable to save file: {err}"),
                                    Some(&detail),
                                    &["Close Without Saving", "Cancel"],
                                )
                            })?;
                            match answer.await {
                                Ok(0) => {}
                                Ok(1..) | Err(_) => should_close = false,
                            }
                        }
                    }
                }

                // Remove the item from the pane.
                if should_close {
                    pane.update_in(cx, |pane, window, cx| {
                        pane.remove_item(item_to_close.item_id(), false, true, window, cx);
                    })
                    .ok();
                }
            }

            pane.update(cx, |_, cx| cx.notify()).ok();
            Ok(())
        })
    }

    pub fn take_active_item(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Box<dyn ItemHandle>> {
        let item = self.active_item()?;
        self.remove_item(item.item_id(), false, false, window, cx);
        Some(item)
    }

    pub fn remove_item(
        &mut self,
        item_id: EntityId,
        activate_pane: bool,
        close_pane_if_empty: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(item_index) = self.index_for_item_id(item_id) else {
            return;
        };
        self.remove_item_at(item_index, activate_pane, close_pane_if_empty, None, window, cx);
    }

    pub(crate) fn remove_item_and_focus_on_pane(
        &mut self,
        item_index: usize,
        activate_pane: bool,
        focus_on_pane_if_closed: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.remove_item_at(item_index, activate_pane, true, Some(focus_on_pane_if_closed), window, cx);
    }

    fn remove_item_at(
        &mut self,
        item_index: usize,
        activate_pane: bool,
        close_pane_if_empty: bool,
        focus_on_pane_if_closed: Option<Entity<Pane>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activation_history.retain(|entry| entry.entity_id != self.items[item_index].item_id());

        if self.is_tab_pinned(item_index) {
            self.pinned_tab_count -= 1;
        }
        if item_index == self.active_item_index {
            let index_to_activate =
                self.activation_history
                    .pop()
                    .and_then(|last_activated_item| {
                        self.items.iter().enumerate().find_map(|(index, item)| {
                            (item.item_id() == last_activated_item.entity_id).then_some(index)
                        })
                    })
                    // No valid activation history entry, so activate the item to the left.
                    .unwrap_or_else(|| item_index.min(self.items.len()).saturating_sub(1));

            let should_activate = activate_pane || self.has_focus(window, cx);
            if self.items.len() == 1 && should_activate {
                self.focus_handle.focus(window, cx);
            } else {
                self.activate_item(index_to_activate, should_activate, should_activate, window, cx);
            }
        }

        let item = self.items.remove(item_index);

        cx.emit(Event::RemovedItem { item: item.clone() });
        if self.items.is_empty() {
            item.deactivated(window, cx);
            if close_pane_if_empty {
                self.update_toolbar(window, cx);
                cx.emit(Event::Remove { focus_on_pane: focus_on_pane_if_closed });
            }
        }

        if item_index < self.active_item_index {
            self.active_item_index -= 1;
        }

        let mode = self.nav_history.mode();
        self.nav_history.set_mode(NavigationMode::ClosingItem);
        item.deactivated(window, cx);
        item.on_removed(cx);
        self.nav_history.set_mode(mode);
        self.unpreview_item_if_preview(item.item_id());

        if let Some(path) = item.project_path(cx) {
            let abs_path =
                self.nav_history.0.lock().paths_by_item.get(&item.item_id()).and_then(|(_, abs_path)| abs_path.clone());

            self.nav_history.0.lock().paths_by_item.insert(item.item_id(), (path, abs_path));
        } else {
            self.nav_history.0.lock().paths_by_item.remove(&item.item_id());
        }

        if self.zoom_out_on_close && self.items.is_empty() && close_pane_if_empty && self.zoomed {
            cx.emit(Event::ZoomOut);
        }

        cx.notify();
    }

    pub async fn save_item(
        project: Entity<Project>,
        pane: Entity<Pane>,
        item: &dyn ItemHandle,
        save_intent: SaveIntent,
        cx: &mut AsyncWindowContext,
    ) -> Result<bool> {
        const CONFLICT_MESSAGE: &str =
            "This file has changed on disk since you started editing it. Do you want to overwrite it?";

        const DELETED_MESSAGE: &str =
            "This file has been deleted on disk since you started editing it. Do you want to recreate it?";
        if save_intent == SaveIntent::Skip {
            let is_saveable_singleton =
                cx.update(|_window, cx| item.can_save(cx) && item.buffer_kind(cx) == ItemBufferKind::Singleton)?;
            if is_saveable_singleton {
                pane.update_in(cx, |_, window, cx| item.reload(project, window, cx))?.await.log_err();
            }
            return Ok(true);
        }
        let Some(item_ix) = pane.read_with(cx, |pane, _| pane.index_for_item(item)) else {
            return Ok(true);
        };

        if (save_intent == SaveIntent::Save
            || save_intent == SaveIntent::FormatAndSave
            || save_intent == SaveIntent::SaveWithoutFormat)
            && cx.update(|_window, cx| !item.capability(cx).editable())?
        {
            return Ok(true);
        }

        let (mut has_conflict, mut is_dirty, mut can_save, can_save_as, is_singleton, has_deleted_file) =
            cx.update(|_window, cx| {
                (
                    item.has_conflict(cx),
                    item.is_dirty(cx),
                    item.can_save(cx),
                    item.can_save_as(cx),
                    item.buffer_kind(cx) == ItemBufferKind::Singleton,
                    item.has_deleted_file(cx),
                )
            })?;

        // when saving a single buffer, we ignore whether or not it's dirty.
        if save_intent == SaveIntent::Save
            || save_intent == SaveIntent::FormatAndSave
            || save_intent == SaveIntent::SaveWithoutFormat
        {
            is_dirty = true;
        }

        if save_intent == SaveIntent::SaveAs {
            is_dirty = true;
            has_conflict = false;
            can_save = false;
        }

        if save_intent == SaveIntent::Overwrite {
            has_conflict = false;
        }

        let should_format = save_intent != SaveIntent::SaveWithoutFormat;

        if has_conflict && can_save {
            if has_deleted_file && is_singleton {
                let answer = pane.update_in(cx, |pane, window, cx| {
                    pane.activate_item(item_ix, true, true, window, cx);
                    window.prompt(PromptLevel::Warning, DELETED_MESSAGE, None, &["Save", "Close", "Cancel"])
                })?;
                match answer.await {
                    Ok(0) => {
                        pane.update_in(cx, |_, window, cx| {
                            item.save(SaveOptions { format: should_format, autosave: false }, project, window, cx)
                        })?
                        .await?;
                    }
                    Ok(1) => {
                        pane.update_in(cx, |pane, window, cx| {
                            pane.remove_item(item.item_id(), false, true, window, cx);
                        })?;
                    }
                    _ => return Ok(false),
                }
                return Ok(true);
            }
            let answer = pane.update_in(cx, |pane, window, cx| {
                pane.activate_item(item_ix, true, true, window, cx);
                window.prompt(PromptLevel::Warning, CONFLICT_MESSAGE, None, &["Overwrite", "Discard Edits", "Cancel"])
            })?;
            match answer.await {
                Ok(0) => {
                    pane.update_in(cx, |_, window, cx| {
                        item.save(SaveOptions { format: should_format, autosave: false }, project, window, cx)
                    })?
                    .await?;
                }
                Ok(1) => pane.update_in(cx, |_, window, cx| item.reload(project, window, cx))?.await?,
                _ => return Ok(false),
            }
        } else if is_dirty && (can_save || can_save_as) {
            if save_intent == SaveIntent::Close {
                let will_autosave = cx.update(|_window, cx| item.can_autosave(cx))?;
                if !will_autosave {
                    let item_id = item.item_id();
                    let answer_task = pane.update_in(cx, |pane, window, cx| {
                        pane.save_modals_spawned.insert(item_id).then(|| {
                            pane.activate_item(item_ix, true, true, window, cx);
                            let prompt = dirty_message_for(item.project_path(cx));
                            window.prompt(PromptLevel::Warning, &prompt, None, &["Save", "Don't Save", "Cancel"])
                        })
                    })?;
                    if let Some(answer_task) = answer_task {
                        let answer = answer_task.await;
                        pane.update(cx, |pane, _| {
                            if !pane.save_modals_spawned.remove(&item_id) {
                                log::error!(
                                    "save modal was not present in spawned modals after awaiting for its answer"
                                );
                            }
                        });
                        match answer {
                            Ok(0) => {}
                            Ok(1) => {
                                // Don't save this file - reload from disk to discard changes
                                pane.update_in(cx, |pane, _, cx| {
                                    if pane.is_tab_pinned(item_ix) && !item.can_save(cx) {
                                        pane.pinned_tab_count -= 1;
                                    }
                                })
                                .log_err();
                                if can_save && is_singleton {
                                    pane.update_in(cx, |_, window, cx| item.reload(project.clone(), window, cx))?
                                        .await
                                        .log_err();
                                }
                                return Ok(true);
                            }
                            _ => return Ok(false), // Cancel
                        }
                    } else {
                        return Ok(false);
                    }
                }
            }

            if can_save {
                pane.update_in(cx, |pane, window, cx| {
                    pane.unpreview_item_if_preview(item.item_id());
                    item.save(SaveOptions { format: should_format, autosave: false }, project, window, cx)
                })?
                .await?;
            } else if can_save_as && is_singleton {
                let suggested_name = cx.update(|_window, cx| item.suggested_filename(cx).to_string())?;
                let new_path = pane.update_in(cx, |pane, window, cx| {
                    pane.activate_item(item_ix, true, true, window, cx);
                    pane.workspace.update(cx, |workspace, cx| {
                        let lister = DirectoryLister(workspace.project().clone());
                        // lint: expect(module_cycle)
                        workspace.prompt_for_new_path(lister, Some(suggested_name), window, cx)
                    })
                })??;
                let Some(new_path) = new_path.await.ok().flatten().into_iter().flatten().next() else {
                    return Ok(false);
                };

                let project_path = pane.update(cx, |pane, cx| {
                    pane.project.update(cx, |project, cx| project.find_or_create_worktree(new_path, true, cx)).ok()
                });
                let save_task = if let Some(project_path) = project_path {
                    let (worktree, path) = project_path.await?;
                    let worktree_id = worktree.read_with(cx, |worktree, _| worktree.id());
                    let new_path = ProjectPath { worktree_id, path };

                    pane.update_in(cx, |pane, window, cx| {
                        if let Some(item) = pane.item_for_path(new_path.clone(), cx) {
                            pane.remove_item(item.item_id(), false, false, window, cx);
                        }

                        item.save_as(project.clone(), new_path, window, cx)
                    })?
                } else {
                    return Ok(false);
                };

                save_task.await?;
                if should_format {
                    pane.update_in(cx, |pane, window, cx| {
                        pane.unpreview_item_if_preview(item.item_id());
                        item.save(SaveOptions { format: true, autosave: false }, project, window, cx)
                    })?
                    .await?;
                }
                return Ok(true);
            }
        }

        Ok(pane.update(cx, |_, cx| {
            cx.emit(Event::UserSavedItem { item: item.downgrade_item(), save_intent });
            true
        }))
    }

    pub(crate) fn autosave_item(
        item: &dyn ItemHandle,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        if item.can_autosave(cx) {
            item.save(SaveOptions { format: true, autosave: true }, project, window, cx)
        } else {
            Task::ready(Ok(()))
        }
    }

    fn focus_active_item(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(active_item) = self.active_item() {
            let focus_handle = active_item.item_focus_handle(cx);
            window.focus(&focus_handle, cx);
        }
    }

    pub fn split(&mut self, direction: SplitDirection, mode: SplitMode, cx: &mut Context<Self>) {
        cx.emit(Event::Split { direction, mode });
    }

    /// Opens `item`'s preview in this pane or beside it. Deferred, since opening
    /// one updates this pane.
    fn open_preview(&self, item: Box<dyn ItemHandle>, to_the_side: bool, window: &Window, cx: &mut Context<Pane>) {
        let workspace = self.workspace.clone();
        let pane = cx.entity();
        window.defer(cx, move |window, cx| {
            workspace
                .update(cx, |workspace, cx| {
                    // lint: expect(module_cycle)
                    preview::open_preview(workspace, item.as_ref(), pane, to_the_side, window, cx);
                })
                .ok();
        });
    }

    pub const fn toolbar(&self) -> &Entity<Toolbar> {
        &self.toolbar
    }

    pub(crate) fn remove_navigation_history_paths(
        &self,
        project_paths: &FxHashSet<ProjectPath>,
        cx: &mut Context<Self>,
    ) {
        let open_item_ids = self.items.iter().map(|item| item.item_id()).collect::<FxHashSet<_>>();
        let mut item_ids = FxHashSet::default();
        self.nav_history.for_each_entry(cx, &mut |entry, (path, _)| {
            if project_paths.contains(&path) && !open_item_ids.contains(&entry.item.id()) {
                item_ids.insert(entry.item.id());
            }
        });
        if item_ids.is_empty() {
            return;
        }
        self.nav_history.remove_items(&item_ids);
        self.nav_history.0.lock().did_update(cx);
    }

    pub(crate) fn handle_deleted_project_item(
        &mut self,
        entry_id: ProjectEntryId,
        window: &mut Window,
        cx: &mut Context<Pane>,
    ) -> Option<()> {
        let item_id = self.items().find_map(|item| {
            (item.buffer_kind(cx) == ItemBufferKind::Singleton && item.project_entry_ids(cx).as_slice() == [entry_id])
                .then(|| item.item_id())
        })?;

        self.remove_item(item_id, false, true, window, cx);
        self.nav_history.remove_item(item_id);

        Some(())
    }

    fn update_toolbar(&self, window: &mut Window, cx: &mut Context<Self>) {
        let active_item = self.items.get(self.active_item_index).map(AsRef::as_ref);
        self.toolbar.update(cx, |toolbar, cx| {
            toolbar.set_active_item(active_item, window, cx);
        });
    }

    fn update_status_bar(&self, window: &Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        let pane = cx.entity();

        window.defer(cx, move |window, cx| {
            let Ok(status_bar) = workspace.read_with(cx, |workspace, _| workspace.status_bar.clone()) else {
                return;
            };

            status_bar.update(cx, move |status_bar, cx| {
                // lint: expect(module_cycle)
                status_bar.set_active_pane(&pane, window, cx);
            });
        });
    }

    fn entry_abs_path(&self, entry: ProjectEntryId, cx: &App) -> Option<PathBuf> {
        let worktree = self.workspace.upgrade()?.read(cx).project().read(cx).worktree_for_entry(entry, cx)?.read(cx);
        let entry = worktree.entry_for_id(entry)?;
        Some(match &entry.canonical_path {
            Some(canonical_path) => canonical_path.to_path_buf(),
            None => worktree.absolutize(&entry.path),
        })
    }

    pub const fn icon_color(selected: bool) -> Color {
        if selected { Color::Default } else { Color::Muted }
    }

    fn toggle_pin_tab(&mut self, _: &TogglePinTab, window: &mut Window, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return;
        }
        let active_tab_ix = self.active_item_index();
        if self.is_tab_pinned(active_tab_ix) {
            self.unpin_tab_at(active_tab_ix, window, cx);
        } else {
            self.pin_tab_at(active_tab_ix, window, cx);
        }
    }

    fn unpin_all_tabs(&mut self, _: &UnpinAllTabs, window: &mut Window, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return;
        }

        let pinned_item_ids = self.pinned_item_ids().into_iter().rev();

        for pinned_item_id in pinned_item_ids {
            if let Some(ix) = self.index_for_item_id(pinned_item_id) {
                self.unpin_tab_at(ix, window, cx);
            }
        }
    }

    fn pin_tab_at(&mut self, ix: usize, window: &Window, cx: &mut Context<Self>) {
        self.change_tab_pin_state(ix, PinOperation::Pin, window, cx);
    }

    fn unpin_tab_at(&mut self, ix: usize, window: &Window, cx: &mut Context<Self>) {
        self.change_tab_pin_state(ix, PinOperation::Unpin, window, cx);
    }

    fn change_tab_pin_state(&mut self, ix: usize, operation: PinOperation, window: &Window, cx: &mut Context<Self>) {
        (|| {
            let pane = cx.entity();

            let destination_index = match operation {
                PinOperation::Pin => self.pinned_tab_count.min(ix),
                PinOperation::Unpin => self.pinned_tab_count.checked_sub(1)?,
            };

            let id = self.item_for_index(ix)?.item_id();
            let should_activate = ix == self.active_item_index;

            if matches!(operation, PinOperation::Pin) {
                self.unpreview_item_if_preview(id);
            }

            match operation {
                PinOperation::Pin => self.pinned_tab_count += 1,
                PinOperation::Unpin => self.pinned_tab_count -= 1,
            }

            if ix == destination_index {
                cx.notify();
            } else {
                self.workspace
                    .update(cx, |_, cx| {
                        cx.defer_in(window, move |_, window, cx| {
                            move_item(&pane, &pane, id, destination_index, should_activate, window, cx);
                        });
                    })
                    .ok()?;
            }

            let event = match operation {
                PinOperation::Pin => Event::ItemPinned,
                PinOperation::Unpin => Event::ItemUnpinned,
            };

            cx.emit(event);

            Some(())
        })();
    }

    const fn is_tab_pinned(&self, ix: usize) -> bool {
        self.pinned_tab_count > ix
    }

    fn has_unpinned_tabs(&self) -> bool {
        self.pinned_tab_count < self.items.len()
    }

    fn activate_unpinned_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.items.is_empty() {
            return;
        }
        let Some(index) =
            self.items().enumerate().find_map(|(index, _item)| (!self.is_tab_pinned(index)).then_some(index))
        else {
            return;
        };
        self.activate_item(index, true, true, window, cx);
    }

    fn render_tab(
        &self,
        ix: usize,
        item: &dyn ItemHandle,
        detail: usize,
        focus_handle: &FocusHandle,
        window: &Window,
        cx: &Context<Pane>,
    ) -> impl IntoElement + use<> {
        let is_active = ix == self.active_item_index;
        let is_preview = self.preview_item_id.is_some_and(|id| id == item.item_id());

        let label = item.tab_content(
            TabContentParams {
                detail: Some(detail),
                selected: is_active,
                preview: is_preview,
                deemphasized: !self.has_focus(window, cx),
                max_title_len: None,
                truncate_title_middle: false,
            },
            window,
            cx,
        );

        let capability = item.capability(cx);
        // The lock takes the leading icon slot, so read-only looks the same on every tab kind.
        let icon = if capability.editable() { item.tab_icon(window, cx) } else { Some(Icon::new(icons::FILE_LOCK)) }
            .map(|icon| icon.size(IconSize::Small).color(Color::Muted));

        let indicator = render_item_indicator(item.boxed_clone(), cx);
        let tab_tooltip_content = item.tab_tooltip_content(cx);
        let item_id = item.item_id();
        let is_first_item = ix == 0;
        let is_last_item = ix == self.items.len() - 1;
        let is_pinned = self.is_tab_pinned(ix);
        let is_permanent = item.is_permanent(cx);
        let position_relative_to_active_item = ix.cmp(&self.active_item_index);

        let tab = Tab::new(ix)
            .style(self.tab_style)
            .position(if is_first_item {
                TabPosition::First
            } else if is_last_item {
                TabPosition::Last
            } else {
                TabPosition::Middle(position_relative_to_active_item)
            })
            .toggle_state(is_active)
            .on_click(cx.listener({
                let item_handle = item.boxed_clone();
                move |pane: &mut Self, event: &ClickEvent, window, cx| {
                    if event.click_count() > 1 {
                        pane.unpreview_item_if_preview(item_id);
                        let extra_actions = item_handle.tab_extra_context_menu_actions(window, cx);
                        if let Some((_, action)) =
                            extra_actions.into_iter().find(|(label, _)| label.as_ref() == "Rename")
                        {
                            // Dispatch action directly through the focus handle to avoid
                            // relay_action's intermediate focus step which can interfere
                            // with inline editors.
                            let focus_handle = item_handle.item_focus_handle(cx);
                            focus_handle.dispatch_action(&*action, window, cx);
                            return;
                        }
                    }
                    pane.activate_item(ix, true, true, window, cx);
                }
            }))
            .on_aux_click(cx.listener(move |pane: &mut Self, event: &ClickEvent, window, cx| {
                if !event.is_middle_click() || is_pinned {
                    return;
                }

                pane.close_item_by_id(item_id, SaveIntent::Close, window, cx).detach_and_log_err(cx);
                cx.stop_propagation();
            }))
            .overlay(self.render_tab_drop_marker(TabDropSide::Before, Some(ix), cx))
            .overlay(self.render_tab_drop_marker(TabDropSide::After, Some(ix), cx))
            .on_drag(
                DraggedTab { item: item.boxed_clone(), pane: cx.entity(), detail, is_active, ix },
                |tab, _, _, cx| cx.new(|_| tab.clone()),
            )
            .when_some(self.can_drop_predicate.clone(), |this, p| this.can_drop(move |a, window, cx| p(a, window, cx)))
            .on_drop(cx.listener(move |this, dragged_tab: &DraggedTab, window, cx| {
                this.drag_split_direction = None;
                this.handle_tab_drop(dragged_tab, ix, false, window, cx);
            }))
            .on_drop(cx.listener(move |this, selection: &DraggedSelection, window, cx| {
                this.drag_split_direction = None;
                this.handle_dragged_selection_drop(selection, Some(ix), window, cx);
            }))
            .start_slot::<Indicator>(indicator)
            .when(!is_permanent, |this| {
                let end_slot = if is_pinned {
                    IconButton::new("unpin tab", icons::PIN)
                        .shape(IconButtonShape::Square)
                        .icon_color(Color::Muted)
                        .size(ButtonSize::None)
                        .icon_size(IconSize::Small)
                        .on_click(cx.listener(move |pane, _, window, cx| {
                            pane.unpin_tab_at(ix, window, cx);
                        }))
                        .map(|this| {
                            if is_active {
                                let focus_handle = focus_handle.clone();
                                this.tooltip(move |window, cx| {
                                    Tooltip::for_action_in(
                                        "Unpin Tab",
                                        &TogglePinTab,
                                        &window.focused(cx).unwrap_or_else(|| focus_handle.clone()),
                                        cx,
                                    )
                                })
                            } else {
                                this.tooltip(Tooltip::text("Unpin Tab"))
                            }
                        })
                } else {
                    // Quiet close button: no fill and no tooltip, only the icon
                    // brightening on hover.
                    IconButton::new("close tab", icons::CLOSE)
                        .visible_on_hover("")
                        .shape(IconButtonShape::Square)
                        .style(ButtonStyle::Transparent)
                        .icon_color(Color::Muted)
                        .hover_color(Color::Default)
                        .size(ButtonSize::None)
                        .icon_size(IconSize::Small)
                        .on_click(cx.listener(move |pane, _, window, cx| {
                            pane.close_item_by_id(item_id, SaveIntent::Close, window, cx).detach_and_log_err(cx);
                        }))
                };
                this.end_slot(end_slot)
            })
            .child(h_flex().id(("pane-tab-content", ix)).gap_1().children(icon).child(label).map(|this| {
                match tab_tooltip_content {
                    Some(TabTooltipContent::Text(text)) => {
                        if capability.editable() {
                            this.tooltip(Tooltip::text(text))
                        } else {
                            this.tooltip(move |_, cx| {
                                let text = text.clone();
                                Tooltip::with_meta(text, None, "Read-Only Tab", cx)
                            })
                        }
                    }
                    Some(TabTooltipContent::Custom(element_fn)) => {
                        this.tooltip(move |window, cx| element_fn(window, cx))
                    }
                    None => this,
                }
            }));

        let single_entry_to_resolve = (self.items[ix].buffer_kind(cx) == ItemBufferKind::Singleton)
            .then(|| self.items[ix].project_entry_ids(cx).first().copied())
            .flatten();

        let total_items = self.items.len();
        let has_multibuffer_items = self.items.iter().any(|item| item.buffer_kind(cx) == ItemBufferKind::Multibuffer);
        let has_items_to_left = ix > 0;
        let has_items_to_right = ix < total_items - 1;
        let is_pinned = self.is_tab_pinned(ix);
        let read_only_tabs = self.read_only_tabs;

        let pane = cx.entity().downgrade();
        let menu_context = item.item_focus_handle(cx);
        let item_handle = item.boxed_clone();

        right_click_menu(ix).trigger(|_, _, _| tab).menu(move |window, cx| {
            let pane = pane.clone();
            let menu_context = menu_context.clone();
            let extra_actions = item_handle.tab_extra_context_menu_actions(window, cx);
            // lint: expect(module_cycle)
            let has_preview = preview::has_preview(item_handle.as_ref(), cx);
            let item_handle = item_handle.boxed_clone();
            ContextMenu::build(window, cx, move |mut menu, window, cx| {
                let close_active_item_action = CloseActiveItem { save_intent: None, close_pinned: true };
                let close_inactive_items_action = CloseOtherItems { save_intent: None, close_pinned: false };
                let close_multibuffers_action = CloseMultibufferItems { save_intent: None, close_pinned: false };
                let close_items_to_the_left_action = CloseItemsToTheLeft { close_pinned: false };
                let close_items_to_the_right_action = CloseItemsToTheRight { close_pinned: false };
                let close_all_items_action = CloseAllItems { save_intent: None, close_pinned: false };
                if let Some(pane) = pane.upgrade() {
                    menu = menu
                        .item(ContextMenuItem::Entry(
                            ContextMenuEntry::new("Close")
                                .action(Box::new(close_active_item_action))
                                .disabled(is_permanent)
                                .handler(window.handler_for(&pane, move |pane, window, cx| {
                                    pane.close_item_by_id(item_id, SaveIntent::Close, window, cx)
                                        .detach_and_log_err(cx);
                                })),
                        ))
                        .item(ContextMenuItem::Entry(
                            ContextMenuEntry::new("Close Others")
                                .action(Box::new(close_inactive_items_action.clone()))
                                .disabled(total_items == 1)
                                .handler(window.handler_for(&pane, move |pane, window, cx| {
                                    pane.close_other_items(&close_inactive_items_action, Some(item_id), window, cx)
                                        .detach_and_log_err(cx);
                                })),
                        ))
                        // We make this optional, instead of using disabled as to not overwhelm the context menu unnecessarily
                        .extend((has_multibuffer_items && !read_only_tabs).then(|| {
                            ContextMenuItem::Entry(
                                ContextMenuEntry::new("Close Multibuffers")
                                    .action(Box::new(close_multibuffers_action.clone()))
                                    .handler(window.handler_for(&pane, move |pane, window, cx| {
                                        pane.close_multibuffer_items(&close_multibuffers_action, window, cx)
                                            .detach_and_log_err(cx);
                                    })),
                            )
                        }))
                        .separator()
                        .item(ContextMenuItem::Entry(
                            ContextMenuEntry::new("Close Left")
                                .action(Box::new(close_items_to_the_left_action.clone()))
                                .disabled(!has_items_to_left)
                                .handler(window.handler_for(&pane, move |pane, window, cx| {
                                    pane.close_items_to_the_left_by_id(
                                        Some(item_id),
                                        &close_items_to_the_left_action,
                                        window,
                                        cx,
                                    )
                                    .detach_and_log_err(cx);
                                })),
                        ))
                        .item(ContextMenuItem::Entry(
                            ContextMenuEntry::new("Close Right")
                                .action(Box::new(close_items_to_the_right_action.clone()))
                                .disabled(!has_items_to_right)
                                .handler(window.handler_for(&pane, move |pane, window, cx| {
                                    pane.close_items_to_the_right_by_id(
                                        Some(item_id),
                                        &close_items_to_the_right_action,
                                        window,
                                        cx,
                                    )
                                    .detach_and_log_err(cx);
                                })),
                        ))
                        .separator()
                        .entry(
                            "Close All",
                            Some(Box::new(close_all_items_action.clone())),
                            window.handler_for(&pane, move |pane, window, cx| {
                                pane.close_all_items(&close_all_items_action, window, cx).detach_and_log_err(cx);
                            }),
                        );

                    let pin_tab_entries = |menu: ContextMenu| {
                        if is_permanent {
                            return menu;
                        }
                        menu.separator().map(|this| {
                            if is_pinned {
                                this.entry(
                                    "Unpin Tab",
                                    Some(TogglePinTab.boxed_clone()),
                                    window.handler_for(&pane, move |pane, window, cx| {
                                        pane.unpin_tab_at(ix, window, cx);
                                    }),
                                )
                            } else {
                                this.entry(
                                    "Pin Tab",
                                    Some(TogglePinTab.boxed_clone()),
                                    window.handler_for(&pane, move |pane, window, cx| {
                                        pane.pin_tab_at(ix, window, cx);
                                    }),
                                )
                            }
                        })
                    };

                    if let Some(entry) = single_entry_to_resolve {
                        let project_path =
                            pane.read(cx).item_for_entry(entry, cx).and_then(|item| item.project_path(cx));
                        let worktree = project_path.as_ref().and_then(|project_path| {
                            pane.read(cx).project.upgrade()?.read(cx).worktree_for_id(project_path.worktree_id, cx)
                        });
                        let has_relative_path = worktree.as_ref().is_some_and(|worktree| {
                            worktree.read(cx).root_entry().is_some_and(worktree::Entry::is_dir)
                        });

                        let entry_abs_path = pane.read(cx).entry_abs_path(entry, cx);
                        let reveal_path = entry_abs_path.clone();
                        let parent_abs_path =
                            entry_abs_path.as_deref().and_then(|abs_path| Some(abs_path.parent()?.to_path_buf()));
                        let relative_path = project_path
                            .as_ref()
                            .map(|project_path| Arc::clone(&project_path.path))
                            .filter(|_| has_relative_path);

                        let visible_in_project_panel =
                            relative_path.is_some() && worktree.is_some_and(|worktree| worktree.read(cx).is_visible());
                        let entry_id = entry.to_usize() as u64;

                        menu = menu
                            .separator()
                            .when_some(entry_abs_path, |menu, abs_path| {
                                menu.entry(
                                    "Copy Path",
                                    Some(Box::new(CopyPath)),
                                    window.handler_for(&pane, move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            abs_path.to_string_lossy().into_owned(),
                                        ));
                                    }),
                                )
                            })
                            .when_some(relative_path, |menu, relative_path| {
                                menu.entry(
                                    "Copy Relative Path",
                                    Some(Box::new(CopyRelativePath)),
                                    window.handler_for(&pane, move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            relative_path.display().to_owned(),
                                        ));
                                    }),
                                )
                            })
                            .map(|menu| {
                                menu.when_some(reveal_path, |menu, reveal_path| {
                                    menu.separator().entry(
                                        utils::reveal_in_file_manager_label(),
                                        Some(Box::new(RevealInFileManager)),
                                        window.handler_for(&pane, move |pane, _, cx| {
                                            if let Some(project) = pane.project.upgrade() {
                                                project.update(cx, |project, cx| {
                                                    project.reveal_path(&reveal_path, cx);
                                                });
                                            } else {
                                                cx.reveal_path(&reveal_path);
                                            }
                                        }),
                                    )
                                })
                            })
                            .map(pin_tab_entries)
                            .when(visible_in_project_panel, |menu| {
                                menu.entry(
                                    "Reveal In Project Panel",
                                    Some(Box::new(RevealInProjectPanel::default())),
                                    window.handler_for(&pane, move |pane, _, cx| {
                                        pane.project
                                            .update(cx, |_, cx| {
                                                cx.emit(project::Event::RevealInProjectPanel(
                                                    ProjectEntryId::from_usize(entry_id as usize),
                                                ));
                                            })
                                            .ok();
                                    }),
                                )
                            })
                            .when_some(parent_abs_path, |menu, parent_abs_path| {
                                menu.entry(
                                    "Open in Terminal",
                                    Some(Box::new(OpenInTerminal)),
                                    window.handler_for(&pane, move |_, window, cx| {
                                        window.dispatch_action(
                                            OpenTerminal { working_directory: parent_abs_path.clone() }.boxed_clone(),
                                            cx,
                                        );
                                    }),
                                )
                            });
                    } else {
                        menu = menu.map(pin_tab_entries);
                    }
                }

                // Add custom item-specific actions
                if !extra_actions.is_empty() || has_preview {
                    menu = menu.separator();
                }
                if has_preview && let Some(pane) = pane.upgrade() {
                    let item_handle = item_handle.boxed_clone();
                    menu = menu.entry(
                        "Open Preview",
                        // lint: expect(module_cycle)
                        Some(Box::new(preview::OpenPreview)),
                        window.handler_for(&pane, move |pane, window, cx| {
                            pane.open_preview(item_handle.boxed_clone(), false, window, cx);
                        }),
                    );
                }
                for (label, action) in extra_actions {
                    menu = menu.action(label, action);
                }

                menu.context(menu_context)
            })
        })
    }

    /// A thin accent bar in the gap on `side` of a tab (or tab-bar strip), shown while a drag that
    /// would land there is over it. With `target_ix`, a dragged tab only shows the side it lands on.
    fn render_tab_drop_marker(&self, side: TabDropSide, target_ix: Option<usize>, cx: &Context<Pane>) -> Div {
        let pane_id = cx.entity_id();
        let offset = -(Tab::spacing(self.tab_style, cx) + TAB_DROP_MARKER_WIDTH) / 2.;
        div()
            .absolute()
            .inset_0()
            .invisible()
            .when_some(self.can_drop_predicate.clone(), |this, p| this.can_drop(move |a, window, cx| p(a, window, cx)))
            .drag_over::<DraggedTab>(move |style, dragged_tab: &DraggedTab, _, _| {
                let lands_here = match target_ix {
                    Some(ix) => {
                        let dragged_ix = (dragged_tab.pane.entity_id() == pane_id).then_some(dragged_tab.ix);
                        tab_drop_side(dragged_ix, ix) == Some(side)
                    }
                    None => true,
                };
                if lands_here { style.visible() } else { style }
            })
            .drag_over::<DraggedSelection>(
                move |style, _, _, _| {
                    if side == TabDropSide::Before { style.visible() } else { style }
                },
            )
            .child(
                div()
                    .absolute()
                    .top(relative(0.2))
                    .bottom(relative(0.2))
                    .w(TAB_DROP_MARKER_WIDTH)
                    .rounded_full()
                    .bg(theme::theme().colors().drop_target_border())
                    .map(|bar| match side {
                        TabDropSide::Before => bar.left(offset),
                        TabDropSide::After => bar.right(offset),
                    }),
            )
    }

    /// Outlined, filled box marking a drop target area; callers set the corner radius.
    fn drop_target_style<E: Styled>(colors: &ThemeColors) -> impl FnOnce(E) -> E + use<E> {
        let (border, background) = (colors.drop_target_border(), colors.drop_target_background());
        move |el| el.border_1().border_color(border).bg(background)
    }

    /// The floating card: rounded, card-coloured, with square content corners kept inside.
    fn card_style<E: Styled>() -> impl FnOnce(E) -> E + use<E> {
        let bg = theme::theme().colors().editor_background;
        move |el| el.rounded(crate::CARD_RADIUS).bg(bg).p(crate::CARD_INSET)
    }

    /// Painted over the card's content: a card-coloured ring filling the
    /// `CARD_INSET` padding whose inner edge is rounded concentric with the
    /// card, so content painted into a corner (active line, minimap thumb, diff
    /// backgrounds) is trimmed to the card's curve. The ring's outer radius
    /// covers the content corners because `CARD_INSET >= radius * (1 - 1/sqrt 2)`.
    fn card_corner_mask_style<E: Styled>(colors: &ThemeColors) -> impl FnOnce(E) -> E + use<E> {
        let bg = colors.editor_background;
        move |el| el.absolute().inset_0().rounded(crate::CARD_RADIUS).border(crate::CARD_INSET).border_color(bg)
    }

    fn render_tab_bar(&mut self, window: &mut Window, cx: &mut Context<Pane>) -> AnyElement {
        if self.workspace.upgrade().is_none() {
            return gpui::Empty.into_any();
        }

        let focus_handle = self.focus_handle.clone();

        let mut tab_items = self
            .items
            .iter()
            .enumerate()
            .zip(tab_details(&self.items, window, cx))
            .map(|((ix, item), detail)| {
                self.render_tab(ix, &**item, detail, &focus_handle, window, cx).into_any_element()
            })
            .collect::<Vec<_>>();
        let tab_count = tab_items.len();
        if self.is_tab_pinned(tab_count) {
            log::warn!(
                "Pinned tab count ({}) exceeds actual tab count ({}). \
                This should not happen. If possible, add reproduction steps, \
                in a comment, to https://github.com/zed-industries/zed/issues/33342",
                self.pinned_tab_count,
                tab_count
            );
            self.pinned_tab_count = tab_count;
        }
        let unpinned_tabs = tab_items.split_off(self.pinned_tab_count);
        let pinned_tabs = tab_items;

        let render_tab_buttons = Rc::clone(&self.render_tab_bar_buttons);
        let (left_children, right_children) = render_tab_buttons(self, window, cx);
        TabBar::new("tab_bar")
            .style(self.tab_style)
            .start_children(self.tab_bar_header.clone())
            .start_children(left_children)
            .end_children(right_children)
            .children(pinned_tabs.len().ne(&0).then(|| {
                let max_scroll = self.tab_bar_scroll_handle.max_offset().x;
                // We need to check both because offset returns delta values even when the scroll handle is not scrollable
                let is_scrolled = self.tab_bar_scroll_handle.offset().x < px(0.);
                // Avoid flickering when max_offset is very small (< 2px).
                // The border adds 1-2px which can push max_offset back to 0, creating a loop.
                let is_scrollable = max_scroll > px(2.0);
                let has_active_unpinned_tab = self.active_item_index >= self.pinned_tab_count;
                h_flex().children(pinned_tabs).when(is_scrollable && is_scrolled, |this| {
                    this.when(has_active_unpinned_tab, Styled::border_r_2)
                        .when(!has_active_unpinned_tab, Styled::border_r_1)
                        .border_color(theme::theme().colors().border)
                })
            }))
            .child(self.render_unpinned_tabs_container(unpinned_tabs, tab_count, cx))
            .into_any_element()
    }

    fn render_unpinned_tabs_container(
        &self,
        unpinned_tabs: Vec<AnyElement>,
        tab_count: usize,
        cx: &Context<Pane>,
    ) -> impl IntoElement {
        h_flex()
            .id("unpinned tabs")
            .overflow_x_scroll()
            .w_full()
            .track_scroll(&self.tab_bar_scroll_handle)
            .on_scroll_wheel(cx.listener(|this, _, _, _| {
                this.suppress_scroll = true;
            }))
            .children(unpinned_tabs)
            .child(self.render_tab_bar_drop_target(tab_count, cx))
    }

    fn render_tab_bar_drop_target(&self, tab_count: usize, cx: &Context<Pane>) -> impl IntoElement {
        div()
            .id("tab_bar_drop_target")
            .min_w_6()
            .h(Tab::container_height(cx))
            .flex_grow_1()
            // HACK: This empty child is currently necessary to force the drop target to appear
            // despite us setting a min width above.
            .child("")
            .relative()
            .child(self.render_tab_drop_marker(TabDropSide::Before, None, cx))
            .on_drop(cx.listener(move |this, dragged_tab: &DraggedTab, window, cx| {
                this.drag_split_direction = None;
                this.handle_tab_drop(dragged_tab, this.items.len(), false, window, cx);
            }))
            .on_drop(cx.listener(move |this, selection: &DraggedSelection, window, cx| {
                this.drag_split_direction = None;
                this.handle_project_entry_drop(selection.active_selection.entry_id, Some(tab_count), window, cx);
            }))
            .map(|this| self.tab_bar_empty_space_behaviour(this, cx))
    }

    /// Empty tab bar space in the window's top row moves and zooms the window
    /// like a titlebar; elsewhere a double click runs the pane's double-click action.
    fn tab_bar_empty_space_behaviour(&self, element: Stateful<Div>, cx: &Context<Pane>) -> Stateful<Div> {
        if self.tab_bar_is_titlebar {
            return utils::window_drag_area(element);
        }
        element.on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            if event.click_count() == 2 {
                window.dispatch_action(this.double_click_dispatch_action.boxed_clone(), cx);
            }
        }))
    }

    /// Keybinding hints shown in an empty pane, styled like the project search landing page.
    fn render_empty_pane_hints(&self, cx: &App) -> impl IntoElement {
        let focus_handle = self.focus_handle.clone();
        v_flex().gap_1().children(empty_pane_hints(self.empty_pane_hints).into_iter().map(
            |(id, label, icon, action)| {
                Button::new(id, label)
                    .start_icon(Icon::new(icon).size(IconSize::Small))
                    .key_binding(KeyBinding::for_action_in(action.as_ref(), &focus_handle, cx))
                    .on_click(move |_event, window, cx| window.dispatch_action(action.boxed_clone(), cx))
            },
        ))
    }

    pub fn set_zoomed(&mut self, zoomed: bool, cx: &mut Context<Self>) {
        self.zoomed = zoomed;
        cx.notify();
    }

    pub const fn is_zoomed(&self) -> bool {
        self.zoomed
    }

    fn handle_drag_move<T: 'static>(&mut self, event: &DragMoveEvent<T>, window: &mut Window, cx: &mut Context<Self>) {
        let can_split_predicate = self.can_split_predicate.take();
        let can_split = match &can_split_predicate {
            Some(can_split_predicate) => can_split_predicate(self, event.dragged_item(), window, cx),
            None => false,
        };
        self.can_split_predicate = can_split_predicate;
        let from_this_pane =
            event.dragged_item().downcast_ref::<DraggedTab>().is_some_and(|tab| tab.pane == cx.entity());
        if !can_split || drags_out_only_tab(from_this_pane, self.items_len()) {
            self.drag_split_direction = None;
            return;
        }

        let rect = event.bounds.size;

        let size = event.bounds.size.width.min(event.bounds.size.height) * DROP_TARGET_SIZE;

        let relative_cursor =
            Point::new(event.event.position.x - event.bounds.left(), event.event.position.y - event.bounds.top());

        let direction = if relative_cursor.x < size
            || relative_cursor.x > rect.width - size
            || relative_cursor.y < size
            || relative_cursor.y > rect.height - size
        {
            [SplitDirection::Up, SplitDirection::Right, SplitDirection::Down, SplitDirection::Left]
                .iter()
                .min_by_key(|side| match side {
                    SplitDirection::Up => relative_cursor.y,
                    SplitDirection::Right => rect.width - relative_cursor.x,
                    SplitDirection::Down => rect.height - relative_cursor.y,
                    SplitDirection::Left => relative_cursor.x,
                })
                .copied()
        } else {
            None
        };

        self.drag_split_direction = direction;
    }

    fn handle_tab_drop(
        &mut self,
        dragged_tab: &DraggedTab,
        ix: usize,
        is_pane_target: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_pane_target
            && ix == self.active_item_index
            && let Some(active_item) = self.active_item()
            && active_item.handle_drop(self, dragged_tab, window, cx)
        {
            return;
        }

        let mut to_pane = cx.entity();
        let split_direction = self.drag_split_direction;
        let item_id = dragged_tab.item.item_id();
        self.unpreview_item_if_preview(item_id);

        let from_pane = dragged_tab.pane.clone();

        self.workspace
            .update(cx, |_, cx| {
                cx.defer_in(window, move |workspace, window, cx| {
                    if let Some(split_direction) = split_direction {
                        // lint: expect(module_cycle)
                        to_pane = workspace.split_pane(to_pane, split_direction, window, cx);
                    }
                    let was_pinned_in_from_pane = from_pane.read_with(cx, |pane, _| {
                        pane.index_for_item_id(item_id).is_some_and(|ix| pane.is_tab_pinned(ix))
                    });
                    let to_pane_old_length = to_pane.read(cx).items.len();
                    move_item(&from_pane, &to_pane, item_id, ix, true, window, cx);
                    to_pane.update(cx, |this, _| {
                        if to_pane == from_pane {
                            let actual_ix = this.items.iter().position(|item| item.item_id() == item_id).unwrap_or(0);

                            let is_pinned_in_to_pane = this.is_tab_pinned(actual_ix);

                            if !was_pinned_in_from_pane && is_pinned_in_to_pane {
                                this.pinned_tab_count += 1;
                            } else if was_pinned_in_from_pane && !is_pinned_in_to_pane {
                                this.pinned_tab_count -= 1;
                            }
                        } else if this.items.len() >= to_pane_old_length {
                            let is_pinned_in_to_pane = this.is_tab_pinned(ix);
                            let item_created_pane = to_pane_old_length == 0;
                            let is_first_position = ix == 0;
                            let was_dropped_at_beginning = item_created_pane || is_first_position;
                            let should_remain_pinned =
                                is_pinned_in_to_pane || (was_pinned_in_from_pane && was_dropped_at_beginning);

                            if should_remain_pinned {
                                this.pinned_tab_count += 1;
                            }
                        }
                    });
                });
            })
            .log_err();
    }

    fn handle_dragged_selection_drop(
        &self,
        dragged_selection: &DraggedSelection,
        dragged_onto: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(active_item) = self.active_item()
            && active_item.handle_drop(self, dragged_selection, window, cx)
        {
            return;
        }

        self.handle_project_entry_drop(dragged_selection.active_selection.entry_id, dragged_onto, window, cx);
    }

    fn handle_project_entry_drop(
        &self,
        project_entry_id: ProjectEntryId,
        target: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(active_item) = self.active_item()
            && active_item.handle_drop(self, &project_entry_id, window, cx)
        {
            return;
        }

        let mut to_pane = cx.entity();
        let split_direction = self.drag_split_direction;
        self.workspace
            .update(cx, |_, cx| {
                cx.defer_in(window, move |workspace, window, cx| {
                    if let Some(project_path) = workspace.project().read(cx).path_for_entry(project_entry_id, cx) {
                        // lint: expect(module_cycle)
                        let load_path_task = workspace.load_path(project_path.clone(), window, cx);
                        cx.spawn_in(window, async move |workspace, cx| {
                            if let Some((project_entry_id, build_item)) =
                                load_path_task.await.notify_workspace_async_err(workspace.clone(), cx)
                            {
                                let (to_pane, new_item_handle) = workspace
                                    .update_in(cx, |workspace, window, cx| {
                                        if let Some(split_direction) = split_direction {
                                            // lint: expect(module_cycle)
                                            to_pane = workspace.split_pane(to_pane, split_direction, window, cx);
                                        }
                                        let new_item_handle = to_pane.update(cx, |pane, cx| {
                                            pane.open_item(
                                                project_entry_id,
                                                project_path,
                                                true,
                                                false,
                                                true,
                                                target,
                                                window,
                                                cx,
                                                build_item,
                                            )
                                        });
                                        (to_pane, new_item_handle)
                                    })
                                    .log_err()?;
                                to_pane
                                    .update_in(cx, |this, window, cx| {
                                        let Some(index) = this.index_for_item(&*new_item_handle) else {
                                            return;
                                        };

                                        if target.is_some_and(|target| this.is_tab_pinned(target)) {
                                            this.pin_tab_at(index, window, cx);
                                        }
                                    })
                                    .ok()?;
                            }
                            Some(())
                        })
                        .detach();
                    }
                });
            })
            .log_err();
    }

    fn pinned_item_ids(&self) -> Vec<EntityId> {
        self.items
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                if self.is_tab_pinned(index) {
                    return Some(item.item_id());
                }

                None
            })
            .collect()
    }

    fn to_the_side_item_ids(&self, item_id: EntityId, side: Side) -> Vec<EntityId> {
        match side {
            Side::Left => {
                self.items().take_while(|item| item.item_id() != item_id).map(|item| item.item_id()).collect()
            }
            Side::Right => {
                self.items().rev().take_while(|item| item.item_id() != item_id).map(|item| item.item_id()).collect()
            }
        }
    }

    fn multibuffer_item_ids(&self, cx: &Context<Pane>) -> Vec<EntityId> {
        self.items()
            .filter(|item| item.buffer_kind(cx) == ItemBufferKind::Multibuffer)
            .map(|item| item.item_id())
            .collect()
    }

    pub const fn drag_split_direction(&self) -> Option<SplitDirection> {
        self.drag_split_direction
    }

    pub(crate) const fn set_empty_pane_hints(&mut self, empty_pane_hints: EmptyPaneHints) {
        self.empty_pane_hints = empty_pane_hints;
    }

    pub const fn set_zoom_out_on_close(&mut self, zoom_out_on_close: bool) {
        self.zoom_out_on_close = zoom_out_on_close;
    }
}

/// Height of every standalone control on the window's top row, and the side
/// of its square icon buttons: the header's text buttons and mode switch
/// track, the tab bar ends, and pill tabs all share it.
pub const TOP_ROW_BUTTON_SIZE: Pixels = px(26.);

/// An icon button for the window's top row: a 16px icon in a 26px square.
pub fn top_row_icon_button(id: impl Into<ElementId>, icon: SvgIcon) -> IconButton {
    IconButton::new(id, icon)
        .icon_size(IconSize::Medium)
        .size(ButtonSize::Medium)
        .width(TOP_ROW_BUTTON_SIZE)
        .height(TOP_ROW_BUTTON_SIZE.into())
}

/// The preview and Zoom buttons, shared by every pane tab bar so they look and
/// behave the same everywhere. Zoom stays rightmost, so a hidden preview button
/// doesn't move it. There are no split buttons: panes split by dragging a tab to an edge.
pub fn render_tab_bar_pane_buttons(pane: &Pane, cx: &mut Context<Pane>) -> Vec<AnyElement> {
    // lint: expect(module_cycle)
    let mut buttons: Vec<AnyElement> = preview::render_tab_bar_preview_button(pane, cx).into_iter().collect();
    buttons.push(render_tab_bar_zoom_button(pane, cx));
    buttons
}

/// The Zoom button alone, for panes that can zoom but never split.
fn render_tab_bar_zoom_button(pane: &Pane, cx: &Context<Pane>) -> AnyElement {
    let zoomed = pane.is_zoomed();
    top_row_icon_button("toggle_zoom", icons::MAXIMIZE)
        .toggle_state(zoomed)
        .selected_icon(icons::MINIMIZE)
        .on_click(cx.listener(|pane, _, window, cx| {
            pane.toggle_zoom(&ToggleZoom, window, cx);
        }))
        .tooltip(move |_window, cx| Tooltip::for_action(if zoomed { "Zoom Out" } else { "Zoom In" }, &ToggleZoom, cx))
        .into_any_element()
}

/// Which actions an empty pane offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EmptyPaneHints {
    /// Editor panes: opening files.
    Files,
    /// Terminal mode panes: a new terminal.
    Terminal,
}

/// Rows of the empty pane's hints, top to bottom: id, label, icon, action.
/// The "new" entry leads because a double click on a titlebar tab bar can't
/// create one.
fn empty_pane_hints(hints: EmptyPaneHints) -> Vec<(&'static str, &'static str, SvgIcon, Box<dyn Action>)> {
    let command_palette = ("empty-pane-command-palette", "Command Palette", icons::COMMAND, Toggle.boxed_clone());
    match hints {
        EmptyPaneHints::Files => vec![
            ("empty-pane-new-file", "New File", icons::PLUS, NewFile.boxed_clone()),
            ("empty-pane-open-file", "Open File", icons::FOLDER_OPEN, Open::DEFAULT.boxed_clone()),
            ("empty-pane-go-to-file", "Go to File", icons::MAGNIFYING_GLASS, ToggleFinder.boxed_clone()),
            command_palette,
        ],
        EmptyPaneHints::Terminal => vec![
            ("empty-pane-new-terminal", "New Terminal", icons::PLUS, crate::NewTerminal.boxed_clone()),
            command_palette,
        ],
    }
}

/// Center (editor) panes get a "+" left of the shared buttons that opens an
/// untitled file in the pane: a top-row tab bar's empty space acts as a
/// titlebar, so a double click there can't create one.
pub(crate) fn set_editor_tab_bar_buttons(pane: &mut Pane, cx: &mut Context<Pane>) {
    pane.set_render_tab_bar_buttons(cx, |pane, window, cx| {
        if !pane.has_focus(window, cx) {
            return (None, None);
        }
        let right_children = h_flex()
            .gap(DynamicSpacing::Base04.rems())
            .child(
                top_row_icon_button("new_file", icons::PLUS)
                    .on_click(|_, window, cx| window.dispatch_action(NewFile.boxed_clone(), cx))
                    .tooltip(Tooltip::for_action_title("New File", &NewFile)),
            )
            .children(render_tab_bar_pane_buttons(pane, cx))
            .into_any_element()
            .into();
        (None, right_children)
    });
}

fn default_render_tab_bar_buttons(
    pane: &mut Pane,
    window: &mut Window,
    cx: &mut Context<Pane>,
) -> (Option<AnyElement>, Option<AnyElement>) {
    if !pane.has_focus(window, cx) {
        return (None, None);
    }
    // Ideally we would return a vec of elements here to pass directly to the [TabBar]'s
    // `end_slot`, but due to needing a view here that isn't possible.
    let right_children = h_flex()
        // Instead we need to replicate the spacing from the [TabBar]'s `end_slot` here.
        .gap(DynamicSpacing::Base04.rems())
        .children(render_tab_bar_pane_buttons(pane, cx))
        .into_any_element()
        .into();
    (None, right_children)
}

impl Focusable for Pane {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// A pane's tab bar. It is a view of its own so it can be cached apart from
/// the pane, which re-renders with every frame of its active item.
struct TabBarView {
    pane: WeakEntity<Pane>,
    _git_subscription: Subscription,
}

impl TabBarView {
    fn new(pane: WeakEntity<Pane>, project: &Entity<Project>, cx: &mut Context<Self>) -> Self {
        // Tab labels are coloured by git status, which changes without the pane hearing of it.
        let git_store = project.read(cx).git_store().clone();
        let git_subscription = cx.subscribe(&git_store, |_, _, event, cx| {
            if git_event_recolors_tabs(event) {
                cx.notify();
            }
        });
        Self { pane, _git_subscription: git_subscription }
    }
}

const fn git_event_recolors_tabs(event: &GitStoreEvent) -> bool {
    matches!(
        event,
        GitStoreEvent::RepositoryUpdated(_, RepositoryEvent::StatusesChanged, _)
            | GitStoreEvent::RepositoryAdded
            | GitStoreEvent::RepositoryRemoved(_)
    )
}

impl Render for TabBarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.pane
            .update(cx, |pane, cx| {
                let tab_bar = Rc::clone(&pane.render_tab_bar)(pane, window, cx);
                pane.with_tab_bar_header_room(tab_bar)
            })
            .unwrap_or_else(|_| gpui::Empty.into_any())
    }
}

/// The actions every pane handles, built once and attached by each pane's render.
static ACTIONS: LazyLock<ActionTable<Pane>> = LazyLock::new(|| {
    let mut table = ActionTable::default();
    add_actions(&mut table);
    table
});

fn add_actions(t: &mut ActionTable<Pane>) {
    let has_preview: fn(&Pane, &App) -> bool = |pane, _| pane.has_preview;
    // lint: expect(module_cycle)
    t.add_if(has_preview, |pane, _: &preview::OpenPreview, window, cx| {
        if let Some(item) = pane.active_item() {
            pane.open_preview(item, false, window, cx);
        }
    });
    // lint: expect(module_cycle)
    t.add_if(has_preview, |pane, _: &preview::OpenPreviewToTheSide, window, cx| {
        if let Some(item) = pane.active_item() {
            pane.open_preview(item, true, window, cx);
        }
    });
    t.add(|pane, split: &SplitLeft, _, cx| pane.split(SplitDirection::Left, split.mode, cx));
    t.add(|pane, split: &SplitUp, _, cx| pane.split(SplitDirection::Up, split.mode, cx));
    t.add(|pane, split: &SplitHorizontal, _, cx| pane.split(SplitDirection::Down, split.mode, cx));
    t.add(|pane, split: &SplitVertical, _, cx| pane.split(SplitDirection::Right, split.mode, cx));
    t.add(|pane, split: &SplitRight, _, cx| pane.split(SplitDirection::Right, split.mode, cx));
    t.add(|pane, split: &SplitDown, _, cx| pane.split(SplitDirection::Down, split.mode, cx));
    t.add(|_, _: &JoinIntoNext, _, cx| cx.emit(Event::JoinIntoNext));
    t.add(|_, _: &JoinAll, _, cx| cx.emit(Event::JoinAll));
    t.add(Pane::toggle_zoom);
    t.add(Pane::zoom_in);
    t.add(Pane::zoom_out);
    t.add(Pane::go_to_older_tag);
    t.add(Pane::go_to_newer_tag);
    t.add(|pane, action: &ActivateItem, window, cx| {
        pane.activate_item(action.0.min(pane.items.len().saturating_sub(1)), true, true, window, cx);
    });
    t.add(Pane::alternate_file);
    t.add(Pane::activate_last_item);
    t.add(Pane::activate_previous_item);
    t.add(Pane::activate_next_item);
    t.add(Pane::swap_item_left);
    t.add(Pane::swap_item_right);
    t.add(Pane::toggle_pin_tab);
    t.add(Pane::unpin_all_tabs);
    t.add(|pane, _: &TogglePreviewTab, window, cx| {
        if let Some(active_item_id) = pane.active_item().map(|i| i.item_id()) {
            if pane.is_active_preview_item(active_item_id) {
                pane.unpreview_item_if_preview(active_item_id);
            } else {
                pane.replace_preview_item_id(active_item_id, window, cx);
            }
        }
    });
    t.add(|pane, action: &CloseActiveItem, window, cx| {
        pane.close_active_item(action, window, cx).detach_and_log_err(cx);
    });
    t.add(|pane, action: &CloseOtherItems, window, cx| {
        pane.close_other_items(action, None, window, cx).detach_and_log_err(cx);
    });
    t.add(|pane, action: &CloseItemsToTheLeft, window, cx| {
        pane.close_items_to_the_left_by_id(None, action, window, cx).detach_and_log_err(cx);
    });
    t.add(|pane, action: &CloseItemsToTheRight, window, cx| {
        pane.close_items_to_the_right_by_id(None, action, window, cx).detach_and_log_err(cx);
    });
    t.add(|pane, action: &CloseAllItems, window, cx| {
        pane.close_all_items(action, window, cx).detach_and_log_err(cx);
    });
    t.add(|pane, action: &CloseMultibufferItems, window, cx| {
        pane.close_multibuffer_items(action, window, cx).detach_and_log_err(cx);
    });
    t.add(|pane, action: &RevealInProjectPanel, _, cx| {
        let entry_id = action.entry_id.map(|id| ProjectEntryId::from_usize(id as usize));
        let active_project_path = pane.active_item().and_then(|item| item.project_path(cx));

        pane.project
            .update(cx, |project, cx| {
                let entry_id = entry_id.or_else(|| {
                    active_project_path.as_ref().and_then(|path| project.entry_for_path(path, cx)).map(|entry| entry.id)
                });
                if let Some(entry_id) = entry_id
                    && project.worktree_for_entry(entry_id, cx).is_some_and(|worktree| worktree.read(cx).is_visible())
                {
                    return cx.emit(project::Event::RevealInProjectPanel(entry_id));
                }

                // When no entry is found, which is the case when
                // working with an unsaved buffer, or the worktree
                // is not visible, for example, a file that doesn't
                // belong to an open project, we can't reveal the
                // entry but we still want to activate the project
                // panel.
                cx.emit(project::Event::ActivateProjectPanel);
            })
            .log_err();
    });
    t.add(|_, _: &menu::Cancel, window, cx| {
        if !cx.stop_active_drag(window) {
            cx.propagate();
        }
    });
}

impl Render for Pane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut key_context = KeyContext::new_with_defaults();
        key_context.add("Pane");
        if self.active_item().is_none() {
            key_context.add("EmptyPane");
        }

        let pill_tabs = self.tab_style == TabStyle::Pill;
        if self.project.upgrade().is_none() {
            return div().track_focus(&self.focus_handle(cx));
        }

        // lint: expect(module_cycle)
        self.has_preview = self.active_item().is_some_and(|item| preview::has_preview(item.as_ref(), cx));

        v_flex()
            .key_context(key_context)
            .track_focus(&self.focus_handle(cx))
            .size_full()
            .flex_none()
            .overflow_hidden()
            .action_table(&cx.entity(), &ACTIONS)
            // A top-row tab bar keeps the card gap from the window edge; the gap moves the window.
            .when(!pill_tabs && self.tab_bar_is_titlebar, |pane| {
                pane.child(utils::window_drag_area(div().id("tab-bar-top-gap")).flex_none().w_full().h(utils::CARD_GAP))
            })
            .when(!pill_tabs, |pane| {
                if self.active_item().is_some() {
                    pane.child(self.cached_tab_bar(cx))
                } else if self.tab_bar_header.is_some() || self.tab_bar_is_titlebar {
                    // Still window chrome: keep the header and the space that moves the window.
                    let tab_bar = TabBar::new("tab_bar")
                        .style(self.tab_style)
                        .start_children(self.tab_bar_header.clone())
                        .child(self.render_tab_bar_drop_target(0, cx))
                        .into_any_element();
                    pane.child(self.with_tab_bar_header_room(tab_bar))
                } else {
                    // Keep the card's top edge where it sits when tabs are open.
                    pane.child(div().flex_none().h(Tab::container_height(cx)))
                }
            })
            .child({
                // main content
                let content = div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    // Everything below the tab bar is the floating card.
                    .when(!pill_tabs, |div| div.map(Self::card_style()))
                    .group("")
                    .overflow_hidden()
                    .on_drag_move::<DraggedTab>(cx.listener(Self::handle_drag_move))
                    .on_drag_move::<DraggedSelection>(cx.listener(Self::handle_drag_move))
                    .map(|div| {
                        if let Some(item) = self.active_item() {
                            div.id("pane_placeholder")
                                .v_flex()
                                .size_full()
                                .overflow_hidden()
                                .child(self.toolbar.clone())
                                .child(
                                    v_flex()
                                        .relative()
                                        .flex_1()
                                        .min_h_0()
                                        .child(item.to_any_view())
                                        // Clear of the item's scrollbar.
                                        .children(self.toolbar.read(cx).floating_items().map(|floating| {
                                            gpui::div().absolute().top_2().right_4().occlude().child(floating)
                                        })),
                                )
                        } else {
                            div.id("pane_placeholder")
                                .h_flex()
                                .size_full()
                                .justify_center()
                                .items_center()
                                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                    if event.click_count() == 2 {
                                        window.dispatch_action(this.double_click_dispatch_action.boxed_clone(), cx);
                                    }
                                }))
                                .child(self.render_empty_pane_hints(cx))
                        }
                    })
                    // Below the drag target, whose border runs along the card edge.
                    .when(!pill_tabs, |content| {
                        content.child(div().map(Self::card_corner_mask_style(theme::theme().colors())))
                    })
                    .child(
                        // drag target
                        div()
                            .invisible()
                            .absolute()
                            .rounded(crate::CARD_RADIUS)
                            .map(Self::drop_target_style(theme::theme().colors()))
                            .group_drag_over::<DraggedTab>("", Styled::visible)
                            .group_drag_over::<DraggedSelection>("", Styled::visible)
                            .when_some(self.can_drop_predicate.clone(), |this, p| {
                                this.can_drop(move |a, window, cx| p(a, window, cx))
                            })
                            .on_drop(cx.listener(move |this, dragged_tab, window, cx| {
                                this.handle_tab_drop(dragged_tab, this.active_item_index(), true, window, cx);
                            }))
                            .on_drop(cx.listener(move |this, selection: &DraggedSelection, window, cx| {
                                this.handle_dragged_selection_drop(selection, None, window, cx);
                            }))
                            .map(|div| {
                                let size = DefiniteLength::Fraction(0.5);
                                match self.drag_split_direction {
                                    None => div.top_0().right_0().bottom_0().left_0(),
                                    Some(SplitDirection::Up) => div.top_0().left_0().right_0().h(size),
                                    Some(SplitDirection::Down) => div.left_0().bottom_0().right_0().h(size),
                                    Some(SplitDirection::Left) => div.top_0().left_0().bottom_0().w(size),
                                    Some(SplitDirection::Right) => div.top_0().bottom_0().right_0().w(size),
                                }
                            }),
                    );
                if pill_tabs {
                    // Pill tabs sit inside the card, above the content (and outside its
                    // split drop zones).
                    v_flex()
                        .flex_1()
                        .min_h_0()
                        .map(Self::card_style())
                        .when(self.active_item().is_some(), |card| card.child(self.cached_tab_bar(cx)))
                        .child(content)
                        .child(div().map(Self::card_corner_mask_style(theme::theme().colors())))
                        .into_any_element()
                } else {
                    content.into_any_element()
                }
            })
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|pane, _, window, cx| {
                    if let Some(workspace) = pane.workspace.upgrade() {
                        window.defer(cx, move |window, cx| {
                            // lint: expect(module_cycle)
                            workspace.update(cx, |workspace, cx| workspace.go_back(window, cx).detach_and_log_err(cx));
                        });
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|pane, _, window, cx| {
                    if let Some(workspace) = pane.workspace.upgrade() {
                        window.defer(cx, move |window, cx| {
                            workspace
                                // lint: expect(module_cycle)
                                .update(cx, |workspace, cx| workspace.go_forward(window, cx).detach_and_log_err(cx));
                        });
                    }
                }),
            )
    }
}

impl ItemNavHistory {
    pub fn is_preview_item(&self) -> bool {
        self.history.0.lock().preview_item_ids.contains(&self.item.id())
    }

    pub fn push<D: 'static + Any + Send + Sync>(&mut self, data: Option<D>, row: Option<u32>, cx: &mut App) {
        if self.item.upgrade().is_some_and(|item| item.include_in_nav_history()) {
            let is_preview_item = self.is_preview_item();
            self.history.push(data, Arc::<dyn WeakItemHandle>::clone(&self.item), is_preview_item, row, cx);
        }
    }

    pub fn navigation_entry(&self, data: Option<Arc<dyn Any + Send + Sync>>) -> NavigationEntry {
        NavigationEntry {
            item: Arc::<dyn WeakItemHandle>::clone(&self.item),
            data,
            timestamp: 0,
            is_preview: self.is_preview_item(),
            row: None,
        }
    }

    pub fn push_tag(&mut self, origin: Option<NavigationEntry>, target: Option<NavigationEntry>) {
        if let (Some(origin_entry), Some(target_entry)) = (origin, target) {
            self.history.push_tag(origin_entry, target_entry);
        }
    }
}

impl NavHistory {
    pub(crate) fn new(workspace: WeakEntity<Workspace>, next_timestamp: Arc<AtomicUsize>) -> NavHistory {
        NavHistory(Arc::new(Mutex::new(NavHistoryState {
            mode: NavigationMode::Normal,
            backward_stack: VecDeque::default(),
            forward_stack: VecDeque::default(),
            closed_stack: VecDeque::default(),
            tag_stack: VecDeque::default(),
            tag_stack_pos: Default::default(),
            paths_by_item: FxHashMap::default(),
            workspace,
            next_timestamp,
            preview_item_ids: FxHashSet::default(),
        })))
    }

    pub(crate) fn can_go_back(&self) -> bool {
        !self.0.lock().backward_stack.is_empty()
    }

    pub(crate) fn can_go_forward(&self) -> bool {
        !self.0.lock().forward_stack.is_empty()
    }

    /// Replaces one pane's preview tab, `old` with `new`, among the preview tabs of all
    /// panes sharing this history.
    fn set_preview_item(&self, old: Option<EntityId>, new: Option<EntityId>) {
        let mut state = self.0.lock();
        if let Some(old) = old {
            state.preview_item_ids.remove(&old);
        }
        if let Some(new) = new {
            state.preview_item_ids.insert(new);
        }
    }

    #[allow(clippy::type_complexity)]
    pub(crate) fn for_each_entry(&self, cx: &App, f: &mut dyn FnMut(&NavigationEntry, (ProjectPath, Option<PathBuf>))) {
        let borrowed_history = self.0.lock();
        borrowed_history
            .forward_stack
            .iter()
            .chain(borrowed_history.backward_stack.iter())
            .chain(borrowed_history.closed_stack.iter())
            .for_each(|entry| {
                if let Some(project_and_abs_path) = borrowed_history.paths_by_item.get(&entry.item.id()) {
                    f(entry, project_and_abs_path.clone());
                } else if let Some(item) = entry.item.upgrade()
                    && let Some(path) = item.project_path(cx)
                {
                    f(entry, (path, None));
                }
            });
    }

    pub(crate) fn set_mode(&self, mode: NavigationMode) {
        self.0.lock().mode = mode;
    }

    fn mode(&self) -> NavigationMode {
        self.0.lock().mode
    }

    pub(crate) fn disable(&self) {
        self.0.lock().mode = NavigationMode::Disabled;
    }

    pub(crate) fn enable(&self) {
        self.0.lock().mode = NavigationMode::Normal;
    }

    pub(crate) fn clear(&self, cx: &mut App) {
        let mut state = self.0.lock();

        if state.backward_stack.is_empty()
            && state.forward_stack.is_empty()
            && state.closed_stack.is_empty()
            && state.paths_by_item.is_empty()
            && state.tag_stack.is_empty()
        {
            return;
        }

        state.mode = NavigationMode::Normal;
        state.backward_stack.clear();
        state.forward_stack.clear();
        state.closed_stack.clear();
        state.paths_by_item.clear();
        state.tag_stack.clear();
        state.tag_stack_pos = 0;
        state.did_update(cx);
    }

    pub(crate) fn pop(&self, mode: NavigationMode, cx: &mut App) -> Option<NavigationEntry> {
        let mut state = self.0.lock();
        let entry = match mode {
            NavigationMode::Normal | NavigationMode::Disabled | NavigationMode::ClosingItem => {
                return None;
            }
            NavigationMode::GoingBack => &mut state.backward_stack,
            NavigationMode::GoingForward => &mut state.forward_stack,
            NavigationMode::ReopeningClosedItem => &mut state.closed_stack,
        }
        .pop_back();
        if entry.is_some() {
            state.did_update(cx);
        }
        entry
    }

    fn push<D: 'static + Any + Send + Sync>(
        &self,
        data: Option<D>,
        item: Arc<dyn WeakItemHandle + Send + Sync>,
        is_preview: bool,
        row: Option<u32>,
        cx: &mut App,
    ) {
        let state = &mut *self.0.lock();
        let new_item_id = item.id();

        let is_same_location = |entry: &NavigationEntry| entry.item.id() == new_item_id && entry.row == row;

        match state.mode {
            NavigationMode::Disabled => {}
            NavigationMode::Normal | NavigationMode::ReopeningClosedItem => {
                state.backward_stack.retain(|entry| !is_same_location(entry));

                if state.backward_stack.len() >= MAX_NAVIGATION_HISTORY_LEN {
                    state.backward_stack.pop_front();
                }
                state.backward_stack.push_back(NavigationEntry {
                    item,
                    data: data.map(|data| Arc::new(data) as Arc<dyn Any + Send + Sync>),
                    timestamp: state.next_timestamp.fetch_add(1, Ordering::SeqCst),
                    is_preview,
                    row,
                });
                state.forward_stack.clear();
            }
            NavigationMode::GoingBack => {
                state.forward_stack.retain(|entry| !is_same_location(entry));

                if state.forward_stack.len() >= MAX_NAVIGATION_HISTORY_LEN {
                    state.forward_stack.pop_front();
                }
                state.forward_stack.push_back(NavigationEntry {
                    item,
                    data: data.map(|data| Arc::new(data) as Arc<dyn Any + Send + Sync>),
                    timestamp: state.next_timestamp.fetch_add(1, Ordering::SeqCst),
                    is_preview,
                    row,
                });
            }
            NavigationMode::GoingForward => {
                state.backward_stack.retain(|entry| !is_same_location(entry));

                if state.backward_stack.len() >= MAX_NAVIGATION_HISTORY_LEN {
                    state.backward_stack.pop_front();
                }
                state.backward_stack.push_back(NavigationEntry {
                    item,
                    data: data.map(|data| Arc::new(data) as Arc<dyn Any + Send + Sync>),
                    timestamp: state.next_timestamp.fetch_add(1, Ordering::SeqCst),
                    is_preview,
                    row,
                });
            }
            NavigationMode::ClosingItem if is_preview => return,
            NavigationMode::ClosingItem => {
                if state.closed_stack.len() >= MAX_NAVIGATION_HISTORY_LEN {
                    state.closed_stack.pop_front();
                }
                state.closed_stack.push_back(NavigationEntry {
                    item,
                    data: data.map(|data| Arc::new(data) as Arc<dyn Any + Send + Sync>),
                    timestamp: state.next_timestamp.fetch_add(1, Ordering::SeqCst),
                    is_preview,
                    row,
                });
            }
        }
        state.did_update(cx);
    }

    pub(crate) fn remove_item(&self, item_id: EntityId) {
        let mut state = self.0.lock();
        state.paths_by_item.remove(&item_id);
        state.retain_entries(|id| id != item_id);
    }

    fn remove_items(&self, item_ids: &FxHashSet<EntityId>) {
        let mut state = self.0.lock();
        for item_id in item_ids {
            state.paths_by_item.remove(item_id);
        }
        state.retain_entries(|id| !item_ids.contains(&id));
    }

    pub fn rename_item(&mut self, item_id: EntityId, project_path: ProjectPath, abs_path: Option<PathBuf>) {
        let mut state = self.0.lock();
        let path_for_item = state.paths_by_item.get_mut(&item_id);
        if let Some(path_for_item) = path_for_item {
            path_for_item.0 = project_path;
            path_for_item.1 = abs_path;
        }
    }

    pub(crate) fn path_for_item(&self, item_id: EntityId) -> Option<(ProjectPath, Option<PathBuf>)> {
        self.0.lock().paths_by_item.get(&item_id).cloned()
    }

    fn push_tag(&self, origin: NavigationEntry, target: NavigationEntry) {
        let mut state = self.0.lock();
        let truncate_to = state.tag_stack_pos;
        state.tag_stack.truncate(truncate_to);
        state.tag_stack.push_back(TagStackEntry { origin, target });
        state.tag_stack_pos = state.tag_stack.len();
    }

    pub(crate) fn pop_tag(&self, mode: TagNavigationMode) -> Option<NavigationEntry> {
        let mut state = self.0.lock();
        match mode {
            TagNavigationMode::Older => {
                if state.tag_stack_pos > 0 {
                    state.tag_stack_pos -= 1;
                    state.tag_stack.get(state.tag_stack_pos).map(|e| e.origin.clone())
                } else {
                    None
                }
            }
            TagNavigationMode::Newer => {
                let entry = state.tag_stack.get(state.tag_stack_pos).map(|e| e.target.clone());
                if state.tag_stack_pos < state.tag_stack.len() {
                    state.tag_stack_pos += 1;
                }
                entry
            }
        }
    }
}

impl NavHistoryState {
    /// Redraws the workspace, whose title bar shows whether back and forward can go anywhere.
    fn did_update(&self, cx: &mut App) {
        if let Some(workspace) = self.workspace.upgrade() {
            cx.defer(move |cx| workspace.update(cx, |_, cx| cx.notify()));
        }
    }

    fn retain_entries(&mut self, retain: impl Fn(EntityId) -> bool) {
        self.backward_stack.retain(|entry| retain(entry.item.id()));
        self.forward_stack.retain(|entry| retain(entry.item.id()));
        self.closed_stack.retain(|entry| retain(entry.item.id()));
        // Keep the tag stack position pointing at the same entry.
        let old_position = self.tag_stack_pos;
        let mut index = 0;
        self.tag_stack.retain(|entry| {
            let keep = retain(entry.origin.item.id()) && retain(entry.target.item.id());
            if index < old_position && !keep {
                self.tag_stack_pos -= 1;
            }
            index += 1;
            keep
        });
    }
}

fn dirty_message_for(buffer_path: Option<ProjectPath>) -> String {
    let path = buffer_path.as_ref().and_then(|p| {
        let path = p.path.display();
        if path.is_empty() { None } else { Some(path) }
    });
    match path {
        Some(path) => {
            let path = truncate_and_remove_front(path, 80);
            format!("{} contains unsaved edits. Do you want to save it?", MarkdownInlineCode(path.as_str()))
        }
        None => "This buffer contains unsaved edits. Do you want to save it?".to_owned(),
    }
}

pub fn tab_details(items: &[Box<dyn ItemHandle>], _window: &Window, cx: &App) -> Vec<usize> {
    disambiguate::compute_disambiguation_details(items, |item, detail| item.tab_content_text(detail, cx))
}

pub fn render_item_indicator(item: Box<dyn ItemHandle>, cx: &App) -> Option<Indicator> {
    let indicator_color = match (item.has_conflict(cx), item.is_dirty(cx)) {
        (true, _) => Color::Warning,
        (_, true) => Color::Accent,
        (false, false) => return None,
    };

    Some(Indicator::dot().color(indicator_color))
}

impl Render for DraggedTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let ui_font = font::ui_font().clone();
        let label = self.item.tab_content(
            TabContentParams {
                detail: Some(self.detail),
                selected: false,
                preview: false,
                deemphasized: false,
                max_title_len: None,
                truncate_title_middle: false,
            },
            window,
            cx,
        );
        let icon = self.item.tab_icon(window, cx).map(|icon| icon.size(IconSize::Small).color(Color::Muted));
        Tab::new("")
            .floating()
            .toggle_state(self.is_active)
            .children(icon)
            .child(label)
            .render(window, cx)
            .font(ui_font)
    }
}

fn tab_strip_height(tab_bar_displayed: bool, is_titlebar: bool, tab_bar_height: Pixels) -> Pixels {
    match (tab_bar_displayed, is_titlebar) {
        (false, _) => px(0.),
        (true, false) => tab_bar_height,
        (true, true) => tab_bar_height + utils::CARD_GAP,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitDirection {
    Up,
    Down,
    Left,
    Right,
}

impl fmt::Display for SplitDirection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SplitDirection::Up => write!(f, "up"),
            SplitDirection::Down => write!(f, "down"),
            SplitDirection::Left => write!(f, "left"),
            SplitDirection::Right => write!(f, "right"),
        }
    }
}

impl SplitDirection {
    pub const fn all() -> [Self; 4] {
        [Self::Up, Self::Down, Self::Left, Self::Right]
    }

    pub fn edge(&self, rect: Bounds<Pixels>) -> Pixels {
        match self {
            Self::Up => rect.origin.y,
            Self::Down => rect.bottom_left().y,
            Self::Left => rect.bottom_left().x,
            Self::Right => rect.bottom_right().x,
        }
    }

    pub(crate) const fn axis(self) -> Axis {
        match self {
            Self::Up | Self::Down => Axis::Vertical,
            Self::Left | Self::Right => Axis::Horizontal,
        }
    }

    pub(crate) const fn increasing(self) -> bool {
        match self {
            Self::Left | Self::Up => false,
            Self::Down | Self::Right => true,
        }
    }

    pub(crate) const fn opposite(self) -> SplitDirection {
        match self {
            Self::Down => Self::Up,
            Self::Up => Self::Down,
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

pub fn move_item(
    source: &Entity<Pane>,
    destination: &Entity<Pane>,
    item_id_to_move: EntityId,
    destination_index: usize,
    activate: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let Some((item_ix, item_handle)) = source
        .read(cx)
        .items()
        .enumerate()
        .find(|(_, item_handle)| item_handle.item_id() == item_id_to_move)
        .map(|(ix, item)| (ix, item.clone()))
    else {
        // Tab was closed during drag
        return;
    };

    if source != destination {
        // Close item from previous pane
        source.update(cx, |source, cx| {
            source.remove_item_and_focus_on_pane(item_ix, false, destination.clone(), window, cx);
        });
    }

    // This automatically removes duplicate items in the pane
    destination.update(cx, |destination, cx| {
        destination.add_item_inner(item_handle, activate, activate, activate, Some(destination_index), window, cx);
        if activate {
            window.focus(&destination.focus_handle(cx), cx);
        }
    });
}

#[cfg(test)]
mod tests {
    use std::f32::consts::SQRT_2;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    use gpui::EntityId;
    use gpui::StyleRefinement;
    use gpui::Styled as _;
    use gpui::WeakEntity;
    use gpui::px;
    use theme::built_in;

    use super::EmptyPaneHints;
    use super::NavHistory;
    use super::Pane;
    use super::TabDropSide;
    use super::drags_out_only_tab;
    use super::empty_pane_hints;
    use super::tab_drop_side;
    use super::tab_strip_height;

    #[test]
    fn split_actions_move_by_default() {
        assert_eq!(super::SplitRight::default().mode, super::SplitMode::MovePane);
    }

    #[test]
    fn actions_handle_each_action_once() {
        let mut table = gpui::ActionTable::default();
        super::add_actions(&mut table);

        assert!(table.action_types().is_sorted_by(|a, b| a < b), "action handled twice");
        assert_eq!(super::ACTIONS.action_types(), table.action_types());
    }

    #[test]
    fn only_preview_actions_are_conditional() {
        use std::any::TypeId;

        use crate::preview::OpenPreview;
        use crate::preview::OpenPreviewToTheSide;

        let mut table = gpui::ActionTable::default();
        super::add_actions(&mut table);
        let conditional: Vec<TypeId> = table
            .action_types()
            .iter()
            .zip(table.conditional())
            .filter_map(|(action_type, conditional)| conditional.then_some(*action_type))
            .collect();
        let mut preview = [TypeId::of::<OpenPreview>(), TypeId::of::<OpenPreviewToTheSide>()];
        preview.sort();

        assert_eq!(conditional, preview);
        assert!(table.action_types().contains(&TypeId::of::<super::CloseActiveItem>()));
        assert!(table.action_types().contains(&TypeId::of::<actions::menu::Cancel>()));
    }

    #[test]
    fn tab_strip_height_works() {
        assert_eq!(tab_strip_height(false, true, px(36.)), px(0.));
        assert_eq!(tab_strip_height(true, false, px(36.)), px(36.));
        assert_eq!(tab_strip_height(true, true, px(36.)), px(36.) + ui::utils::CARD_GAP);
    }

    #[test]
    fn card_inset_covers_square_content_corners() {
        // The corner mask's ring (outer radius CARD_RADIUS) must reach the
        // content's square corner, which is (CARD_RADIUS - CARD_INSET) * sqrt 2
        // from the shared curve centre.
        let inner = f32::from(crate::CARD_RADIUS - crate::CARD_INSET);
        assert!(inner * SQRT_2 <= f32::from(crate::CARD_RADIUS));
    }

    #[test]
    fn card_corner_mask_style_works() {
        let colors = built_in::theme().colors().clone();
        let style = Pane::card_corner_mask_style(&colors)(StyleRefinement::default());

        assert_eq!(style.border_color, Some(colors.editor_background));
        assert_eq!(style.background, None);
        assert_eq!(style.border_widths.top, Some(crate::CARD_INSET.into()));
        assert_eq!(style.border_widths.left, Some(crate::CARD_INSET.into()));
        assert_eq!(style.corner_radii.top_left, Some(crate::CARD_RADIUS.into()));
    }

    #[test]
    fn drags_out_only_tab_works() {
        assert!(drags_out_only_tab(true, 1));
        assert!(!drags_out_only_tab(true, 2));
        assert!(!drags_out_only_tab(false, 1));
        assert!(!drags_out_only_tab(false, 0));
    }

    #[test]
    fn empty_pane_hints_works() {
        let hints = empty_pane_hints(EmptyPaneHints::Files);
        let labels: Vec<_> = hints.iter().map(|(_, label, _, _)| *label).collect();
        assert_eq!(labels, ["New File", "Open File", "Go to File", "Command Palette"]);
        assert!(hints[0].3.partial_eq(&crate::NewFile));

        let hints = empty_pane_hints(EmptyPaneHints::Terminal);
        let labels: Vec<_> = hints.iter().map(|(_, label, _, _)| *label).collect();
        assert_eq!(labels, ["New Terminal", "Command Palette"]);
        assert!(hints[0].3.partial_eq(&crate::NewTerminal));
    }

    #[test]
    fn tab_drop_side_works() {
        assert_eq!(tab_drop_side(None, 2), Some(TabDropSide::Before));
        assert_eq!(tab_drop_side(Some(4), 2), Some(TabDropSide::Before));
        assert_eq!(tab_drop_side(Some(0), 2), Some(TabDropSide::After));
        assert_eq!(tab_drop_side(Some(2), 2), None);
    }

    #[test]
    fn shared_nav_history_tracks_each_panes_preview() {
        let history = NavHistory::new(WeakEntity::new_invalid(), Arc::new(AtomicUsize::new(0)));
        assert!(!history.can_go_back());
        assert!(!history.can_go_forward());

        let (left_preview, right_preview, next_left_preview) =
            (EntityId::from(1), EntityId::from(2), EntityId::from(3));
        history.set_preview_item(None, Some(left_preview));
        history.set_preview_item(None, Some(right_preview));
        // Replacing one pane's preview leaves the other pane's alone.
        history.set_preview_item(Some(left_preview), Some(next_left_preview));
        let preview_item_ids = history.0.lock().preview_item_ids.clone();
        assert!(!preview_item_ids.contains(&left_preview));
        assert!(preview_item_ids.contains(&right_preview));
        assert!(preview_item_ids.contains(&next_left_preview));

        history.set_preview_item(Some(right_preview), None);
        assert!(!history.0.lock().preview_item_ids.contains(&right_preview));
    }

    #[test]
    fn drop_target_style_works() {
        let colors = built_in::theme().colors().clone();
        let style = Pane::drop_target_style(&colors)(StyleRefinement::default().rounded(px(8.)));

        assert_eq!(style.border_color, Some(colors.drop_target_border()));
        assert_eq!(style.background, Some(colors.drop_target_background().into()));
        assert_eq!(style.border_widths.top, Some(px(1.).into()));
        assert_eq!(style.border_widths.left, Some(px(1.).into()));
        assert_eq!(style.corner_radii.top_left, Some(px(8.).into()));
    }

    #[test]
    fn git_event_recolors_tabs_on_status_changes_only() {
        use project::git_store::GitStoreEvent;
        use project::git_store::RepositoryEvent;
        use project::git_store::RepositoryId;

        use super::git_event_recolors_tabs;

        let id = RepositoryId(1);
        assert!(git_event_recolors_tabs(&GitStoreEvent::RepositoryUpdated(id, RepositoryEvent::StatusesChanged, true)));
        assert!(git_event_recolors_tabs(&GitStoreEvent::RepositoryAdded));
        assert!(git_event_recolors_tabs(&GitStoreEvent::RepositoryRemoved(id)));
        assert!(!git_event_recolors_tabs(&GitStoreEvent::JobsUpdated));
        assert!(!git_event_recolors_tabs(&GitStoreEvent::ActiveWorktreeChanged));
    }
}
