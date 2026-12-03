use std::cell::Cell;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use actions::editor::MoveDown;
use actions::editor::MoveUp;
use actions::menu;
use anyhow::Result;
use editor::Editor;
use editor::EditorEvent;
use editor::SelectionEffects;
use editor::actions::SelectAll;
use editor::scroll::Autoscroll;
use gpui::AnyElement;
use gpui::App;
use gpui::Bounds;
use gpui::ClickEvent;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Div;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ListSizingBehavior;
use gpui::ListState;
use gpui::MouseButton;
use gpui::MouseUpEvent;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::Rems;
use gpui::ScrollStrategy;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::Task;
use gpui::UniformListScrollHandle;
use gpui::Window;
use gpui::actions;
use gpui::canvas;
use gpui::div;
use gpui::list;
use gpui::px;
use gpui::uniform_list;
use gpui_shared_string::SharedString;
use head::Head;
use ui::Checkbox;
use ui::Divider;
use ui::DocumentationAside;
use ui::DynamicSpacing;
use ui::KeyBinding;
use ui::Label;
use ui::Tooltip;
use ui::h_flex;
use workspace::ModalView;

mod head;
pub mod highlighted_match_with_paths;
pub mod parts;
mod render;
mod shape;

pub const DEFAULT_MODAL_WIDTH: Rems = Rems(34.0);
const DEFAULT_MODAL_MAX_HEIGHT: Rems = Rems(24.0);

enum ElementContainer {
    List(ListState),
    UniformList(UniformListScrollHandle),
}

pub enum Direction {
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollBehavior {
    RevealSelected,
    PreserveOffset,
}

actions!(
    picker,
    [
        /// Confirms the selected completion in the picker.
        pub ConfirmCompletion,
        /// Toggles multi-select mode, in which clicking items adds them to
        /// the selection instead of opening them
        pub ToggleMultiSelect,
        /// Toggles the current item in the multi-selection and advances to
        /// the next item, starting multi-select mode if it isn't already
        /// active
        pub MultiSelectNext,
    ]
);

/// ConfirmInput is an alternative editor action which - instead of selecting active picker entry - treats pickers editor input literally,
/// performing some kind of action on it.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ConfirmInput {
    pub secondary: bool,
}
gpui::action!(picker, ConfirmInput, no_build);

struct PendingUpdateMatches {
    delegate_update_matches: Option<Task<()>>,
    _task: Task<Result<()>>,
}

#[derive(Clone, Copy)]
enum Presentation {
    /// A self-contained modal: draws its own elevated background and dismisses
    /// when it loses focus.
    Modal,
    /// A popover attached to a menu/trigger: draws its own elevated background
    /// and dismisses when it loses focus.
    Popover,
    /// Embedded inside a larger container (e.g. another modal) that provides its
    /// own chrome and handles dismissal.
    Embedded,
}

pub struct Picker<D: PickerDelegate> {
    pub delegate: D,
    element_container: ElementContainer,
    head: Head,
    pending_update_matches: Option<PendingUpdateMatches>,
    confirm_on_update: Option<bool>,
    select_instead_of_open: bool,
    /// The picker's width and max height; see [`Picker::initial_width`].
    shape: shape::Shape,
    /// An external control to display a scrollbar in the `Picker`.
    show_scrollbar: bool,
    /// How the picker is presented, which controls its chrome and behavior.
    presentation: Presentation,
    /// Bounds tracking for the picker container (for aside positioning).
    picker_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Bounds tracking for items (for aside positioning) - maps item index to bounds.
    item_bounds: Rc<RefCell<HashMap<usize, Bounds<Pixels>>>>,
    reopenable: bool,
    /// Shared by every picker with this delegate type.
    pub(crate) actions: &'static gpui::ActionTable<Self>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum PickerEditorPosition {
    #[default]
    /// Render the editor at the start of the picker. Usually the top.
    Start,
    /// Render the editor at the end of the picker. Usually the bottom.
    End,
}

pub trait PickerDelegate: Sized + 'static {
    type ListItem: IntoElement;

    fn match_count(&self) -> usize;
    fn selected_index(&self) -> usize;
    fn separators_after_indices(&self) -> Vec<usize> {
        Vec::new()
    }
    fn set_hovered_index(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        self.set_selected_index(ix, window, cx);
    }
    fn set_selected_index(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Picker<Self>>);

    /// Called before the picker handles `SelectPrevious` or `SelectNext`. Return `Some(query)` to
    /// set a new query and prevent the default selection behavior.
    fn select_history(
        &mut self,
        _direction: Direction,
        _query: &str,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<String> {
        None
    }
    fn can_select(&self, _ix: usize, _window: &mut Window, _cx: &mut Context<Picker<Self>>) -> bool {
        true
    }
    fn select_on_hover(&self) -> bool {
        true
    }

    // Allows binding some optional effect to when the selection changes.
    #[allow(clippy::type_complexity)]
    fn selected_index_changed(
        &self,
        _ix: usize,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> Option<Box<dyn Fn(&mut Window, &mut App) + 'static>> {
        None
    }
    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str>;
    fn no_matches_text(&self, _window: &mut Window, _cx: &mut App) -> Option<SharedString> {
        Some("No matches".into())
    }
    fn update_matches(&mut self, query: String, window: &mut Window, cx: &mut Context<Picker<Self>>) -> Task<()>;

    // Delegates that support this method (e.g. the CommandPalette) can chose to block on any background
    // work for up to `duration` to try and get a result synchronously.
    // This avoids a flash of an empty command-palette on cmd-shift-p, and lets workspace::SendKeystrokes
    // mostly work when dismissing a palette.
    fn finalize_update_matches(
        &mut self,
        _query: String,
        _duration: Duration,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> bool {
        false
    }

    /// Override if you want to have <enter> update the query instead of confirming.
    fn confirm_update_query(&mut self, _window: &mut Window, _cx: &mut Context<Picker<Self>>) -> Option<String> {
        None
    }
    fn confirm(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Picker<Self>>);
    /// Whether this delegate supports selecting multiple items at once. When
    /// `true`, the delegate owns the multi-selection state; the picker only
    /// drives the generic UX (toggle action, indicator, click routing).
    fn supports_multi_select(&self) -> bool {
        false
    }
    /// Whether the item at `ix` is part of the current multi-selection.
    fn is_item_selected(&self, _ix: usize) -> bool {
        false
    }
    /// Toggle whether the item at `ix` is part of the multi-selection. Items
    /// that cannot participate in multi-selection (e.g. non-file entries)
    /// should leave the selection unchanged.
    fn toggle_item_selected(&mut self, _ix: usize, _window: &mut Window, _cx: &mut Context<Picker<Self>>) {}
    /// Number of items currently in the multi-selection.
    fn selected_item_count(&self) -> usize {
        0
    }
    /// Clear the multi-selection.
    fn clear_selection(&mut self, _cx: &mut Context<Picker<Self>>) {}
    /// Open every item in the multi-selection. Called on confirm when the
    /// selection is non-empty; implementations should clear the selection.
    fn confirm_multi(&mut self, _secondary: bool, _window: &mut Window, _cx: &mut Context<Picker<Self>>) {}
    /// Instead of interacting with currently selected entry, treats editor input literally,
    /// performing some kind of action on it.
    fn confirm_input(&mut self, _secondary: bool, _window: &mut Window, _: &mut Context<Picker<Self>>) {}
    fn dismissed(&mut self, window: &mut Window, cx: &mut Context<Picker<Self>>);
    fn should_dismiss(&self) -> bool {
        true
    }
    fn confirm_completion(
        &mut self,
        _query: String,
        _window: &mut Window,
        _: &mut Context<Picker<Self>>,
    ) -> Option<String> {
        None
    }
    /// Called when `SelectChild` fires (e.g. shift-right-arrow). Return `Some(query)`
    /// to step into the currently selected item (e.g. a directory); the picker
    /// will set the query and refresh matches.
    fn select_child(&mut self, _window: &mut Window, _cx: &mut Context<Picker<Self>>) -> Option<String> {
        None
    }

    /// Called when `SelectParent` fires (e.g. shift-left-arrow). Return `Some(query)`
    /// to step back to the parent; the picker will set the query and refresh
    /// matches.
    fn select_parent(&mut self, _window: &mut Window, _cx: &mut Context<Picker<Self>>) -> Option<String> {
        None
    }

    fn editor_position(&self) -> PickerEditorPosition {
        PickerEditorPosition::default()
    }

    /// Prevent closing the modal on clicking in a popover menu that protrudes
    /// out, for menus added by the delegate.
    fn has_another_open_menu(&self, _window: &Window, _cx: &App) -> bool {
        false
    }

    /// An optional control rendered at the trailing edge of the search bar, e.g.
    /// a filter toggle. Returning `Some` is the easy way to add such a control;
    /// for full control over the search bar, override [`Self::render_editor`].
    fn searchbar_trailer(&self, _window: &mut Window, _cx: &mut Context<Picker<Self>>) -> Option<AnyElement> {
        None
    }

    /// Overrides the search bar entirely. Most delegates should return `None`
    /// to get the picker-rendered default (which includes
    /// [`Self::searchbar_trailer`] and the multi-select toggle); override for
    /// full control over the search bar.
    fn render_editor(
        &self,
        _editor: &Entity<Editor>,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> Option<Div> {
        None
    }

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        window: &mut Window,
        cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem>;

    fn render_match_with_checkbox(
        &self,
        _ix: usize,
        _selected: bool,
        _checkbox: AnyElement,
        _window: &mut Window,
        _cx: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        None
    }

    fn render_header(&self, _window: &mut Window, _: &mut Context<Picker<Self>>) -> Option<AnyElement> {
        None
    }

    /// The picker's footer; there is none unless the delegate renders one.
    fn render_footer(&self, _window: &mut Window, _: &mut Context<Picker<Self>>) -> Option<AnyElement> {
        None
    }

    fn documentation_aside(&self, _window: &mut Window, _cx: &mut Context<Picker<Self>>) -> Option<DocumentationAside> {
        None
    }

    /// Returns the index of the item whose documentation aside should be shown.
    /// This is used to position the aside relative to that item.
    /// Typically this is the hovered item, not necessarily the selected item.
    fn documentation_aside_index(&self) -> Option<usize> {
        None
    }
}

impl<D: PickerDelegate> Focusable for Picker<D> {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.head {
            Head::Editor(editor) => editor.focus_handle(cx),
            Head::Empty(head) => head.focus_handle(cx),
        }
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Clone, Copy)]
enum ContainerKind {
    List,
    UniformList,
}

impl<D: PickerDelegate> Picker<D> {
    /// A picker, which displays its matches using `gpui::uniform_list`, all matches should have the same height.
    /// The picker allows the user to perform search items by text.
    /// If `PickerDelegate::render_match` can return items with different heights, use `Picker::list`.
    pub fn uniform_list(delegate: D, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let head = Head::editor(delegate.placeholder_text(window, cx), Self::on_input_editor_event, window, cx);

        Self::new(delegate, ContainerKind::UniformList, head, window, cx)
    }

    /// A picker like [`list()`](Self::list) whose query editor is supplied by
    /// the caller.
    pub fn list_with_query_editor(
        delegate: D,
        query_editor: Entity<Editor>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let head = Head::with_editor(
            query_editor,
            delegate.placeholder_text(window, cx),
            Self::on_input_editor_event,
            window,
            cx,
        );

        Self::new(delegate, ContainerKind::List, head, window, cx)
    }

    /// A picker, which displays its matches using `gpui::uniform_list`, all matches should have the same height.
    /// If `PickerDelegate::render_match` can return items with different heights, use `Picker::list`.
    pub fn nonsearchable_uniform_list(delegate: D, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let head = Head::empty(Self::on_empty_head_blur, window, cx);

        Self::new(delegate, ContainerKind::UniformList, head, window, cx)
    }

    /// A picker, which displays its matches using `gpui::list`, matches can have different heights.
    /// The picker allows the user to perform search items by text.
    /// If `PickerDelegate::render_match` only returns items with the same height, use `Picker::uniform_list` as its implementation is optimized for that.
    pub fn list(delegate: D, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let head = Head::editor(delegate.placeholder_text(window, cx), Self::on_input_editor_event, window, cx);

        Self::new(delegate, ContainerKind::List, head, window, cx)
    }

    fn new(delegate: D, container: ContainerKind, head: Head, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let element_container = Self::create_element_container(container);
        let mut this = Self {
            delegate,
            head,
            element_container,
            pending_update_matches: None,
            confirm_on_update: None,
            select_instead_of_open: false,
            shape: shape::Shape::default(),
            show_scrollbar: false,
            presentation: Presentation::Modal,
            picker_bounds: Rc::new(Cell::new(None)),
            actions: Self::actions(),
            item_bounds: Rc::new(RefCell::new(HashMap::default())),
            reopenable: true,
        };
        if this.reopenable {
            let focus_handle = this.focus_handle(cx);
            workspace::register_reopenable_picker(&focus_handle, cx);
        }
        this.update_matches(String::new(), window, cx);
        // give the delegate 4ms to render the first set of suggestions.
        this.delegate.finalize_update_matches(String::new(), Duration::from_millis(4), window, cx);
        this
    }

    fn create_element_container(container: ContainerKind) -> ElementContainer {
        match container {
            ContainerKind::UniformList => ElementContainer::UniformList(UniformListScrollHandle::new()),
            ContainerKind::List => ElementContainer::List(ListState::new(0, gpui::ListAlignment::Top, px(1000.))),
        }
    }

    /// Overrides the picker's width. Pickers default to [`DEFAULT_MODAL_WIDTH`];
    /// only call this for pickers that need a different width (e.g. narrow
    /// popover selectors). The width is also the picker's minimum.
    pub const fn initial_width(mut self, width: Rems) -> Self {
        self.shape.width = width;
        self
    }

    /// Keeps the results area at its max height instead of shrinking to fit,
    /// so the picker's size doesn't change with the number of matches.
    pub const fn fixed_height(mut self) -> Self {
        self.shape.fixed_height = true;
        self
    }

    pub const fn show_scrollbar(mut self, show_scrollbar: bool) -> Self {
        self.show_scrollbar = show_scrollbar;
        self
    }

    /// Controls whether a modal hosting this picker can be revealed again with
    /// `workspace::ReopenLastPicker` after it's dismissed. Defaults to `true`;
    /// pass `false` to exclude this picker. As a builder, this only takes effect
    /// while constructing the picker, before it's opened.
    pub fn reopenable(mut self, reopenable: bool, cx: &mut App) -> Self {
        if reopenable == self.reopenable {
            return self;
        }
        self.reopenable = reopenable;
        let focus_handle = self.focus_handle(cx);
        if reopenable {
            workspace::register_reopenable_picker(&focus_handle, cx);
        } else {
            workspace::deregister_reopenable_picker(&focus_handle, cx);
        }
        self
    }

    /// Presents the picker as embedded inside a larger container that provides
    /// its own chrome and dismissal, rather than the default self-contained
    /// modal. Use [`popover`](Self::popover) instead for menu-attached pickers.
    pub const fn embedded(mut self) -> Self {
        self.presentation = Presentation::Embedded;
        self
    }

    /// Presents the picker as a popover surface: it draws its own elevated
    /// background (like a modal) but is not resizable. Use this for pickers
    /// shown inside a menu/popover.
    pub const fn popover(mut self) -> Self {
        self.set_popover();
        self
    }

    pub(crate) const fn set_popover(&mut self) {
        self.presentation = Presentation::Popover;
    }

    /// Whether the picker draws its own elevated background and dismisses on
    /// blur (modals and popovers, but not embedded pickers).
    const fn draws_own_container(&self) -> bool {
        matches!(self.presentation, Presentation::Modal | Presentation::Popover)
    }

    pub fn list_measure_all(mut self) -> Self {
        if let ElementContainer::List(state) = self.element_container {
            self.element_container = ElementContainer::List(state.measure_all());
        }
        self
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle(cx).focus(window, cx);
    }

    fn set_hovered_index(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let match_count = self.delegate.match_count();
        if match_count == 0 {
            return;
        }

        if !self.delegate.can_select(ix, window, cx) {
            return;
        }

        let previous_index = self.delegate.selected_index();
        self.delegate.set_hovered_index(ix, window, cx);
        let current_index = self.delegate.selected_index();

        if previous_index != current_index
            && let Some(action) = self.delegate.selected_index_changed(ix, window, cx)
        {
            action(window, cx);
        }
    }

    /// Handles the selecting an index, and passing the change to the delegate.
    /// If `fallback_direction` is set to `None`, the index will not be selected
    /// if the element at that index cannot be selected.
    /// If `fallback_direction` is set to
    /// `Some(..)`, the next selectable element will be selected in the
    /// specified direction (Down or Up), cycling through all elements until
    /// finding one that can be selected or returning if there are no selectable elements.
    /// If `scroll_to_index` is true, the new selected index will be scrolled into
    /// view.
    ///
    /// If some effect is bound to `selected_index_changed`, it will be executed.
    pub fn set_selected_index(
        &mut self,
        mut ix: usize,
        fallback_direction: Option<Direction>,
        scroll_to_index: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let match_count = self.delegate.match_count();
        if match_count == 0 {
            return;
        }

        if let Some(bias) = fallback_direction {
            let mut curr_ix = ix;
            while !self.delegate.can_select(curr_ix, window, cx) {
                curr_ix = match bias {
                    Direction::Down => {
                        if curr_ix == match_count - 1 {
                            0
                        } else {
                            curr_ix + 1
                        }
                    }
                    Direction::Up => {
                        if curr_ix == 0 {
                            match_count - 1
                        } else {
                            curr_ix - 1
                        }
                    }
                };
                // There is no item that can be selected
                if ix == curr_ix {
                    return;
                }
            }
            ix = curr_ix;
        } else if !self.delegate.can_select(ix, window, cx) {
            return;
        }

        let previous_index = self.delegate.selected_index();
        self.delegate.set_selected_index(ix, window, cx);
        let current_index = self.delegate.selected_index();

        if previous_index != current_index {
            if let Some(action) = self.delegate.selected_index_changed(ix, window, cx) {
                action(window, cx);
            }
            if scroll_to_index {
                self.scroll_to_item_index(ix);
            }
        }
    }

    fn select_next(&mut self, _: &menu::SelectNext, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query(cx);
        if let Some(query) = self.delegate.select_history(Direction::Down, &query, window, cx) {
            self.set_query(&query, window, cx);
            return;
        }
        let count = self.delegate.match_count();
        if count > 0 {
            let index = self.delegate.selected_index();
            let ix = if index == count - 1 { 0 } else { index + 1 };
            self.set_selected_index(ix, Some(Direction::Down), true, window, cx);
            cx.notify();
        }
    }

    fn editor_move_up(&mut self, _: &MoveUp, window: &mut Window, cx: &mut Context<Self>) {
        self.select_previous(&menu::SelectPrevious, window, cx);
    }

    fn select_previous(&mut self, _: &menu::SelectPrevious, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query(cx);
        if let Some(query) = self.delegate.select_history(Direction::Up, &query, window, cx) {
            self.set_query(&query, window, cx);
            return;
        }
        let count = self.delegate.match_count();
        if count > 0 {
            let index = self.delegate.selected_index();
            let ix = if index == 0 { count - 1 } else { index - 1 };
            self.set_selected_index(ix, Some(Direction::Up), true, window, cx);
            cx.notify();
        }
    }

    fn editor_move_down(&mut self, _: &MoveDown, window: &mut Window, cx: &mut Context<Self>) {
        self.select_next(&menu::SelectNext, window, cx);
    }

    fn select_first(&mut self, _: &menu::SelectFirst, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.delegate.match_count();
        if count > 0 {
            self.set_selected_index(0, Some(Direction::Down), true, window, cx);
            cx.notify();
        }
    }

    fn select_last(&mut self, _: &menu::SelectLast, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.delegate.match_count();
        if count > 0 {
            self.set_selected_index(count - 1, Some(Direction::Up), true, window, cx);
            cx.notify();
        }
    }

    pub fn cycle_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.delegate.match_count();
        let index = self.delegate.selected_index();
        let new_index = if index + 1 == count { 0 } else { index + 1 };
        self.set_selected_index(new_index, Some(Direction::Down), true, window, cx);
        cx.notify();
    }

    pub fn cancel(&mut self, _: &menu::Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.delegate.should_dismiss() {
            self.select_instead_of_open = false;
            self.delegate.clear_selection(cx);
            self.delegate.dismissed(window, cx);
            cx.emit(DismissEvent);
        }
    }

    fn toggle_multi_select(&mut self, _: &ToggleMultiSelect, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.delegate.supports_multi_select() {
            cx.propagate();
            return;
        }
        self.select_instead_of_open = !self.select_instead_of_open;
        if !self.select_instead_of_open {
            self.delegate.clear_selection(cx);
        }
        cx.notify();
    }

    fn multi_select_next(&mut self, _: &MultiSelectNext, window: &mut Window, cx: &mut Context<Self>) {
        // Propagate so `tab` retains its other meanings (e.g.
        // `ConfirmCompletion`) in pickers without multi-select.
        if !self.delegate.supports_multi_select() {
            cx.propagate();
            return;
        }
        self.select_instead_of_open = true;
        let ix = self.delegate.selected_index();
        self.delegate.toggle_item_selected(ix, window, cx);
        self.select_next(&menu::SelectNext, window, cx);
        cx.notify();
    }

    fn confirm(&mut self, _: &menu::Confirm, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_update_matches.is_some()
            && !self.delegate.finalize_update_matches(self.query(cx), Duration::from_millis(16), window, cx)
        {
            self.confirm_on_update = Some(false);
        } else {
            self.pending_update_matches.take();
            self.do_confirm(false, window, cx);
        }
    }

    fn secondary_confirm(&mut self, _: &menu::SecondaryConfirm, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_update_matches.is_some()
            && !self.delegate.finalize_update_matches(self.query(cx), Duration::from_millis(16), window, cx)
        {
            self.confirm_on_update = Some(true);
        } else {
            self.do_confirm(true, window, cx);
        }
    }

    fn confirm_input(&mut self, input: &ConfirmInput, window: &mut Window, cx: &mut Context<Self>) {
        self.delegate.confirm_input(input.secondary, window, cx);
    }

    fn confirm_completion(&mut self, _: &ConfirmCompletion, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(new_query) = self.delegate.confirm_completion(self.query(cx), window, cx) {
            self.set_query(&new_query, window, cx);
        } else {
            cx.propagate();
        }
    }
    fn select_child(&mut self, _: &menu::SelectChild, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(new_query) = self.delegate.select_child(window, cx) {
            self.set_query(&new_query, window, cx);
        } else {
            cx.propagate();
        }
    }

    fn select_parent(&mut self, _: &menu::SelectParent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(new_query) = self.delegate.select_parent(window, cx) {
            self.set_query(&new_query, window, cx);
        } else {
            cx.propagate();
        }
    }

    fn handle_click(&mut self, ix: usize, secondary: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        window.prevent_default();
        if !self.delegate.can_select(ix, window, cx) {
            return;
        }
        self.set_selected_index(ix, None, false, window, cx);
        if self.delegate.supports_multi_select() && (secondary || self.select_instead_of_open) {
            self.select_instead_of_open = true;
            self.delegate.toggle_item_selected(ix, window, cx);
            cx.notify();
        } else {
            self.do_confirm(secondary, window, cx);
        }
    }

    fn do_confirm(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.delegate.supports_multi_select() && self.delegate.selected_item_count() > 0 {
            self.select_instead_of_open = false;
            self.delegate.confirm_multi(secondary, window, cx);
        } else if let Some(update_query) = self.delegate.confirm_update_query(window, cx) {
            self.set_query(&update_query, window, cx);
            self.set_selected_index(0, Some(Direction::Down), false, window, cx);
        } else {
            self.delegate.confirm(secondary, window, cx);
        }
    }

    fn on_input_editor_event(
        &mut self,
        editor: &Entity<Editor>,
        event: &EditorEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            EditorEvent::BufferEdited(_) => {
                let query = editor.read(cx).text(cx);
                self.update_matches(query, window, cx);
            }
            EditorEvent::Blurred => {
                // Opening a footer/search-bar menu blurs the editor; don't
                // dismiss the picker while such a menu is open/focused.
                let menu_focused = self.delegate.has_another_open_menu(window, cx);
                if self.draws_own_container() && window.is_window_active() && !menu_focused {
                    self.cancel(&menu::Cancel, window, cx);
                }
            }
            // lint: expect(wildcard_match) only some variants matter here
            _ => {}
        }
    }

    fn on_empty_head_blur(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Head::Empty(_) = &self.head else {
            panic!("unexpected call");
        };
        if window.is_window_active() {
            self.cancel(&menu::Cancel, window, cx);
        }
    }

    pub fn refresh_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.head {
            Head::Editor(editor) => {
                let placeholder = self.delegate.placeholder_text(window, cx);

                editor.update(cx, |editor, cx| editor.set_placeholder_text(&placeholder, window, cx));
                cx.notify();
            }
            Head::Empty(_) => {}
        }
    }

    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query(cx);
        self.update_matches(query, window, cx);
    }

    pub fn update_matches(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        self.update_matches_with_options(query, ScrollBehavior::RevealSelected, window, cx);
    }

    pub fn update_matches_with_options(
        &mut self,
        query: String,
        scroll_behavior: ScrollBehavior,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delegate_pending_update_matches = self.delegate.update_matches(query, window, cx);

        self.matches_updated(scroll_behavior, cx);
        // This struct ensures that we can synchronously drop the task returned by the
        // delegate's `update_matches` method and the task that the picker is spawning.
        // If we simply capture the delegate's task into the picker's task, when the picker's
        // task gets synchronously dropped, the delegate's task would keep running until
        // the picker's task has a chance of being scheduled, because dropping a task happens
        // asynchronously.
        self.pending_update_matches = Some(PendingUpdateMatches {
            delegate_update_matches: Some(delegate_pending_update_matches),
            _task: cx.spawn_in(window, async move |this, cx| {
                let delegate_pending_update_matches = this.update(cx, |this, _| {
                    this.pending_update_matches
                        .as_mut()
                        .expect("pending update is set before the task runs")
                        .delegate_update_matches
                        .take()
                        .expect("pending update is set before the task runs")
                })?;
                delegate_pending_update_matches.await;
                this.update_in(cx, |this, window, cx| {
                    this.matches_updated(scroll_behavior, cx);
                    if let Some(secondary) = this.confirm_on_update.take() {
                        this.do_confirm(secondary, window, cx);
                    }
                })
            }),
        });
    }

    fn matches_updated(&mut self, scroll_behavior: ScrollBehavior, cx: &mut Context<Self>) {
        let match_count = self.delegate.match_count();

        match &mut self.element_container {
            ElementContainer::List(state) => match scroll_behavior {
                ScrollBehavior::RevealSelected => {
                    state.reset(match_count);
                    let index = self.delegate.selected_index();
                    self.scroll_to_item_index(index);
                }
                ScrollBehavior::PreserveOffset => {
                    let offset = state.logical_scroll_top();
                    state.reset(match_count);
                    state.scroll_to(offset);
                }
            },
            ElementContainer::UniformList(_) => match scroll_behavior {
                ScrollBehavior::RevealSelected => {
                    let index = self.delegate.selected_index();
                    self.scroll_to_item_index(index);
                }
                ScrollBehavior::PreserveOffset => {}
            },
        }
        self.pending_update_matches = None;
        cx.notify();
    }

    pub fn query(&self, cx: &App) -> String {
        match &self.head {
            Head::Editor(editor) => editor.read(cx).text(cx),
            Head::Empty(_) => String::new(),
        }
    }

    pub fn set_query(&self, query: &str, window: &mut Window, cx: &mut App) {
        if let Head::Editor(editor) = &self.head {
            editor.update(cx, |editor, cx| {
                editor.set_text(query, window, cx);
                let end = editor.buffer().read(cx).len(cx);
                editor.change_selections(SelectionEffects::scroll(Autoscroll::Next), window, cx, |s| {
                    s.select_ranges(Some(end..end));
                });
            });
        }
    }

    /// Selects the entire query, so the next keystroke replaces it (and a single
    /// backspace clears it). Matches the buffer search bar's seeded-query behavior.
    pub fn select_query(&self, window: &mut Window, cx: &mut App) {
        if let Head::Editor(editor) = &self.head {
            editor.update(cx, |editor, cx| editor.select_all(&SelectAll, window, cx));
        }
    }

    fn scroll_to_item_index(&mut self, ix: usize) {
        match &mut self.element_container {
            ElementContainer::List(state) => state.scroll_to_reveal_item(ix),
            ElementContainer::UniformList(scroll_handle) => scroll_handle.scroll_to_item(ix, ScrollStrategy::Nearest),
        }
    }

    pub fn is_scrolled_to_end(&self) -> Option<bool> {
        match &self.element_container {
            ElementContainer::List(state) => state.is_scrolled_to_end(),
            ElementContainer::UniformList(scroll_handle) => scroll_handle.is_scrolled_to_end(),
        }
    }

    fn render_element(&self, window: &mut Window, cx: &mut Context<Self>, ix: usize) -> impl IntoElement + use<D> {
        let item_bounds = Rc::clone(&self.item_bounds);
        let selectable = ix < self.delegate.match_count() && self.delegate.can_select(ix, window, cx);

        let supports_multi_select = self.delegate.supports_multi_select();
        let is_multi_selected = supports_multi_select && self.delegate.is_item_selected(ix);
        let multi_select_active = supports_multi_select && self.select_instead_of_open;

        let item_with_checkbox = if multi_select_active && selectable {
            let checkbox = self.render_multi_select_indicator(ix, is_multi_selected, cx).into_any_element();
            self.delegate.render_match_with_checkbox(ix, ix == self.delegate.selected_index(), checkbox, window, cx)
        } else {
            None
        };

        let use_fallback_indicator = multi_select_active && selectable && item_with_checkbox.is_none();
        let focus_handle = self.focus_handle(cx);

        div()
            .id(("item", ix))
            .when(selectable, gpui::Styled::cursor_pointer)
            .when(use_fallback_indicator, |this| this.hover(|s| s.bg(theme::theme().colors().ghost_element_hover)))
            .when(multi_select_active && selectable, |this| {
                this.tooltip(Tooltip::element(move |_window, cx| {
                    h_flex()
                        .gap_2()
                        .child(
                            h_flex()
                                .gap_1()
                                .child(KeyBinding::for_action_in(&MultiSelectNext, &focus_handle, cx))
                                .child(Label::new("Select")),
                        )
                        .child(Divider::vertical())
                        .child(
                            h_flex()
                                .gap_1()
                                .child(KeyBinding::for_action_in(&menu::Confirm, &focus_handle, cx))
                                .child(Label::new("Open")),
                        )
                        .into_any_element()
                }))
            })
            .child(
                canvas(
                    move |bounds, _window, _cx| {
                        item_bounds.borrow_mut().insert(ix, bounds);
                    },
                    |_bounds, _state, _window, _cx| {},
                )
                .size_full()
                .absolute()
                .top_0()
                .left_0(),
            )
            .when(!self.delegate.select_on_hover(), |this| {
                this.on_mouse_down(MouseButton::Left, |_, window, _cx| {
                    window.prevent_default();
                })
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.handle_click(ix, event.modifiers().secondary(), window, cx);
            }))
            // As of this writing, GPUI intercepts `ctrl-[mouse-event]`s on macOS
            // and produces right mouse button events. This matches platforms norms
            // but means that UIs which depend on holding ctrl down (such as the tab
            // switcher) can't be clicked on. Hence, this handler.
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseUpEvent, window, cx| {
                    // We specifically want to use the platform key here, as
                    // ctrl will already be held down for the tab switcher.
                    this.handle_click(ix, event.modifiers.platform, window, cx);
                }),
            )
            .when(self.delegate.select_on_hover(), |this| {
                this.on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                    if *hovered {
                        this.set_hovered_index(ix, window, cx);
                        cx.notify();
                    }
                }))
            })
            .map(|row| {
                if let Some(item) = item_with_checkbox {
                    row.child(item)
                } else if supports_multi_select {
                    row.child(
                        h_flex()
                            // Headers and separators cannot be part of the
                            // selection, so they get no indicator.
                            .when(use_fallback_indicator, |this| {
                                this.child(self.render_multi_select_indicator(ix, is_multi_selected, cx))
                            })
                            .children(self.delegate.render_match(ix, ix == self.delegate.selected_index(), window, cx)),
                    )
                } else {
                    row.children(self.delegate.render_match(ix, ix == self.delegate.selected_index(), window, cx))
                }
            })
            .when(self.delegate.separators_after_indices().contains(&ix), |picker| {
                picker.border_color(theme::theme().colors().border_variant).border_b_1().py(px(-1.0))
            })
    }

    fn render_multi_select_indicator(&self, ix: usize, is_selected: bool, cx: &Context<Self>) -> impl IntoElement {
        Checkbox::new(("picker-multi-select-checkbox", ix), is_selected.into())
            .fill()
            .elevation(ui::ElevationIndex::ModalSurface)
            .on_click(cx.listener(move |this, _: &ui::ToggleState, window, cx| {
                // Don't let the row's click handler also toggle the item.
                cx.stop_propagation();
                this.delegate.toggle_item_selected(ix, window, cx);
                cx.notify();
            }))
    }

    fn render_element_container(&self, cx: &Context<Self>) -> impl IntoElement {
        // A picker that shrinks to fit its content infers the list's size from
        // its items; a fixed-height one lets the list fill the results area.
        let sizing_behavior =
            if self.shape.fixed_height { ListSizingBehavior::Auto } else { ListSizingBehavior::Infer };

        match &self.element_container {
            ElementContainer::UniformList(scroll_handle) => uniform_list(
                "candidates",
                self.delegate.match_count(),
                cx.processor(move |picker, visible_range: Range<usize>, window, cx| {
                    visible_range.map(|ix| picker.render_element(window, cx, ix)).collect()
                }),
            )
            .with_sizing_behavior(sizing_behavior)
            .flex_grow_1()
            .py_1()
            .track_scroll(scroll_handle)
            .into_any_element(),
            ElementContainer::List(state) => list(
                state.clone(),
                cx.processor(|this, ix, window, cx| this.render_element(window, cx, ix).into_any_element()),
            )
            .with_sizing_behavior(sizing_behavior)
            .flex_grow_1()
            .py(DynamicSpacing::Base04.rems())
            .into_any_element(),
        }
    }
}

impl<D: PickerDelegate> EventEmitter<DismissEvent> for Picker<D> {}
impl<D: PickerDelegate> ModalView for Picker<D> {}

impl<D: PickerDelegate> gpui::FluentBuilder for Picker<D> {}
