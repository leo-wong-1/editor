use std::any::Any;
use std::any::TypeId;
use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use gpui::Action;
use gpui::AnyElement;
use gpui::AnyEntity;
use gpui::AnyView;
use gpui::App;
use gpui::Context;
use gpui::Entity;
use gpui::EntityId;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::IntoElement as _;
use gpui::Pixels;
use gpui::Point;
use gpui::Render;
use gpui::Task;
use gpui::TaskExt as _;
use gpui::WeakEntity;
use gpui::Window;
use gpui_shared_string::SharedString;
use language::Capability;
use project::Project;
use project::ProjectPath;
use smallvec::SmallVec;
use ui::Color;
use ui::Icon;
use ui::Label;
use ui::LabelCommon as _;
use worktree::ProjectEntryId;

// lint: expect(module_cycle)
use crate::ItemNavHistory;
use crate::Workspace;
use crate::invalid_item_view::InvalidItemView;
// lint: expect(module_cycle)
use crate::item_registry::SerializableItemRegistry;
// lint: expect(module_cycle)
use crate::pane;
// lint: expect(module_cycle)
use crate::pane::Pane;
// lint: expect(module_cycle)
use crate::searchable::SearchableItemHandle;

#[derive(Clone, Copy, Debug)]
pub struct SaveOptions {
    pub format: bool,
    pub autosave: bool,
}

impl Default for SaveOptions {
    fn default() -> Self {
        Self { format: true, autosave: false }
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Hash, Debug)]
pub enum ItemEvent {
    CloseItem,
    UpdateTab,
    UpdateActivePath,
    Edit,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct TabContentParams {
    pub detail: Option<usize>,
    pub selected: bool,
    pub preview: bool,
    /// Tab content should be deemphasized when active pane does not have focus.
    pub deemphasized: bool,
    /// Maximum character length for the title. None = use the item's own default (typically MAX_TAB_TITLE_LEN).
    pub max_title_len: Option<usize>,
    pub truncate_title_middle: bool,
}

impl TabContentParams {
    /// Returns the text color to be used for the tab content.
    pub const fn text_color(&self) -> Color {
        if self.deemphasized {
            if self.selected { Color::Muted } else { Color::Hidden }
        } else if self.selected {
            Color::Default
        } else {
            Color::Muted
        }
    }

    /// Returns the color for a plain (status-free) tab icon: accented only on the selected tab of
    /// the focused pane.
    pub const fn icon_color(&self) -> Color {
        if self.selected && !self.deemphasized { Color::Accent } else { Color::Muted }
    }
}

pub enum TabTooltipContent {
    Text(SharedString),
    #[allow(clippy::type_complexity)]
    Custom(Box<dyn Fn(&mut Window, &mut App) -> AnyView>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemBufferKind {
    Multibuffer,
    Singleton,
    None,
}

pub trait Item: Focusable + EventEmitter<Self::Event> + Render + Sized {
    type Event;

    /// Returns the tab contents.
    ///
    /// By default this returns a [`Label`] that displays that text from
    /// `tab_content_text`.
    fn tab_content(&self, params: TabContentParams, _window: &Window, cx: &App) -> AnyElement {
        let text = self.tab_content_text(params.detail.unwrap_or_default(), cx);

        Label::new(text).single_line().color(params.text_color()).into_any_element()
    }

    /// Returns the textual contents of the tab.
    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString;

    /// Returns the suggested filename for saving this item.
    /// By default, returns the tab content text.
    fn suggested_filename(&self, cx: &App) -> SharedString {
        self.tab_content_text(0, cx)
    }

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<Icon> {
        None
    }

    /// Returns the tab tooltip text.
    ///
    /// Use this if you don't need to customize the tab tooltip content.
    fn tab_tooltip_text(&self, _: &App) -> Option<SharedString> {
        None
    }

    /// Returns the tab tooltip content.
    ///
    /// By default this returns a Tooltip text from
    /// `tab_tooltip_text`.
    fn tab_tooltip_content(&self, cx: &App) -> Option<TabTooltipContent> {
        self.tab_tooltip_text(cx).map(TabTooltipContent::Text)
    }

    fn to_item_events(_event: &Self::Event, _f: &mut dyn FnMut(ItemEvent)) {}

    fn deactivated(&mut self, _window: &mut Window, _: &mut Context<Self>) {}
    fn on_removed(&self, _cx: &mut Context<Self>) {}
    fn workspace_deactivated(&mut self, _window: &mut Window, _: &mut Context<Self>) {}
    fn navigate(&mut self, _: Arc<dyn Any + Send>, _window: &mut Window, _: &mut Context<Self>) -> bool {
        false
    }

    /// (model id, Item).
    fn for_each_project_item(&self, _: &App, _: &mut dyn FnMut(EntityId, &dyn project::ProjectItem)) {}
    fn buffer_kind(&self, _cx: &App) -> ItemBufferKind {
        ItemBufferKind::None
    }

    /// Returns the project path that should be treated as active for this item.
    ///
    /// Singleton items use their only project item by default. Items backed by
    /// multiple buffers should override this to return the path for the buffer
    /// under the primary cursor or otherwise selected sub-item.
    fn active_project_path(&self, cx: &App) -> Option<ProjectPath> {
        if self.buffer_kind(cx) != ItemBufferKind::Singleton {
            return None;
        }

        let mut result = None;
        self.for_each_project_item(cx, &mut |_, item| {
            result = item.project_path(cx);
        });
        result
    }

    // lint: expect(module_cycle)
    fn set_nav_history(&mut self, _: ItemNavHistory, _window: &mut Window, _: &mut Context<Self>) {}

    fn is_dirty(&self, _: &App) -> bool {
        false
    }
    /// Whether closing this item would kill a process, so closing asks first.
    fn has_running_process(&self, _: &App) -> bool {
        false
    }
    fn capability(&self, _: &App) -> Capability {
        Capability::ReadWrite
    }

    fn has_deleted_file(&self, _: &App) -> bool {
        false
    }
    fn has_conflict(&self, _: &App) -> bool {
        false
    }
    fn can_save(&self, _cx: &App) -> bool {
        false
    }
    fn can_save_as(&self, _: &App) -> bool {
        false
    }

    fn save(
        &mut self,
        _options: SaveOptions,
        _project: Entity<Project>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        unreachable!("save() must be implemented if can_save() returns true")
    }
    fn save_as(
        &mut self,
        _project: Entity<Project>,
        _path: ProjectPath,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        unreachable!("save_as() must be implemented if can_save() returns true")
    }
    fn reload(&mut self, _project: Entity<Project>, _window: &mut Window, _cx: &mut Context<Self>) -> Task<Result<()>> {
        unreachable!("reload() must be implemented if can_save() returns true")
    }

    fn act_as_type<'a>(&'a self, type_id: TypeId, self_handle: &'a Entity<Self>, _: &'a App) -> Option<AnyEntity> {
        (TypeId::of::<Self>() == type_id).then(|| self_handle.clone().into())
    }

    // lint: expect(module_cycle)
    fn as_searchable(&self, _: &Entity<Self>, _: &App) -> Option<Box<dyn SearchableItemHandle>> {
        None
    }

    fn added_to_workspace(&mut self, _workspace: &mut Workspace, _window: &mut Window, _cx: &mut Context<Self>) {}

    fn show_toolbar(&self) -> bool {
        true
    }

    /// A view the pane shows as its own card to the left of the item's card,
    /// e.g. commit details beside the commit diff.
    fn side_card(&self, _: &App) -> Option<AnyView> {
        None
    }

    /// A permanent tab has no close button and no close action closes it.
    fn is_permanent(&self, _: &App) -> bool {
        false
    }

    fn pixel_position_of_cursor(&self, _: &App) -> Option<Point<Pixels>> {
        None
    }

    fn preserve_preview(&self, _cx: &App) -> bool {
        false
    }

    fn include_in_nav_history() -> bool {
        true
    }

    /// Called when the containing pane receives a drop on the item or the item's tab.
    /// Returns `true` to consume it and suppress the pane's default drop behavior.
    // lint: expect(module_cycle)
    fn handle_drop(&self, _active_pane: &Pane, _dropped: &dyn Any, _window: &mut Window, _cx: &mut App) -> bool {
        false
    }

    /// Returns additional actions to add to the tab's context menu.
    /// Each entry is a label and an action to dispatch.
    fn tab_extra_context_menu_actions(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Vec<(SharedString, Box<dyn Action>)> {
        Vec::new()
    }
}

pub trait SerializableItem: Item {
    fn serialized_item_kind() -> &'static str;

    fn deserialize(
        _project: Entity<Project>,
        _workspace: WeakEntity<Workspace>,
        _state: serde_json::Value,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<Entity<Self>>>;

    /// The state `.ed/workspace.json` keeps for this tab, or `None` to leave the
    /// tab out.
    fn serialize(&self, workspace: &Workspace, cx: &App) -> Option<serde_json::Value>;

    /// Whether `event` changed state that `serialize` saves.
    fn should_serialize(&self, event: &Self::Event) -> bool;
}

pub trait SerializableItemHandle: ItemHandle {
    fn serialized_item_kind(&self) -> &'static str;
    fn serialize(&self, workspace: &Workspace, cx: &App) -> Option<serde_json::Value>;
    fn should_serialize(&self, event: &dyn Any, cx: &App) -> bool;
}

impl<T> SerializableItemHandle for Entity<T>
where
    T: SerializableItem,
{
    fn serialized_item_kind(&self) -> &'static str {
        T::serialized_item_kind()
    }

    fn serialize(&self, workspace: &Workspace, cx: &App) -> Option<serde_json::Value> {
        self.read(cx).serialize(workspace, cx)
    }

    fn should_serialize(&self, event: &dyn Any, cx: &App) -> bool {
        event.downcast_ref::<T::Event>().is_some_and(|event| self.read(cx).should_serialize(event))
    }
}

pub trait ItemHandle: 'static + Send {
    fn item_focus_handle(&self, cx: &App) -> FocusHandle;
    fn tab_content(&self, params: TabContentParams, window: &Window, cx: &App) -> AnyElement;
    fn tab_content_text(&self, detail: usize, cx: &App) -> SharedString;
    fn suggested_filename(&self, cx: &App) -> SharedString;
    fn tab_icon(&self, window: &Window, cx: &App) -> Option<Icon>;
    fn tab_tooltip_content(&self, cx: &App) -> Option<TabTooltipContent>;
    fn project_path(&self, cx: &App) -> Option<ProjectPath>;
    fn project_entry_ids(&self, cx: &App) -> SmallVec<[ProjectEntryId; 3]>;
    fn project_item_model_ids(&self, cx: &App) -> SmallVec<[EntityId; 3]>;
    fn for_each_project_item(&self, _: &App, _: &mut dyn FnMut(EntityId, &dyn project::ProjectItem));
    fn buffer_kind(&self, cx: &App) -> ItemBufferKind;
    fn boxed_clone(&self) -> Box<dyn ItemHandle>;
    fn added_to_pane(
        &self,
        workspace: &mut Workspace,
        // lint: expect(module_cycle)
        pane: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    );
    fn deactivated(&self, window: &mut Window, cx: &mut App);
    fn on_removed(&self, cx: &mut App);
    fn workspace_deactivated(&self, window: &mut Window, cx: &mut App);
    fn navigate(&self, data: Arc<dyn Any + Send>, window: &mut Window, cx: &mut App) -> bool;
    fn item_id(&self) -> EntityId;
    fn to_any_view(&self) -> AnyView;
    fn is_dirty(&self, cx: &App) -> bool;
    fn has_running_process(&self, cx: &App) -> bool;
    fn capability(&self, cx: &App) -> Capability;
    fn has_deleted_file(&self, cx: &App) -> bool;
    fn has_conflict(&self, cx: &App) -> bool;
    fn can_save(&self, cx: &App) -> bool;
    fn can_save_as(&self, cx: &App) -> bool;
    fn save(
        &self,
        options: SaveOptions,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>>;
    fn save_as(
        &self,
        project: Entity<Project>,
        path: ProjectPath,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>>;
    fn reload(&self, project: Entity<Project>, window: &mut Window, cx: &mut App) -> Task<Result<()>>;
    fn act_as_type(&self, type_id: TypeId, cx: &App) -> Option<AnyEntity>;
    fn to_serializable_item_handle(&self, cx: &App) -> Option<Box<dyn SerializableItemHandle>>;
    fn on_release(&self, cx: &mut App, callback: Box<dyn FnOnce(&mut App) + Send>) -> gpui::Subscription;
    // lint: expect(module_cycle)
    fn to_searchable_item_handle(&self, cx: &App) -> Option<Box<dyn SearchableItemHandle>>;
    fn show_toolbar(&self, cx: &App) -> bool;
    fn side_card(&self, cx: &App) -> Option<AnyView>;
    fn is_permanent(&self, cx: &App) -> bool;
    fn pixel_position_of_cursor(&self, cx: &App) -> Option<Point<Pixels>>;
    fn downgrade_item(&self) -> Box<dyn WeakItemHandle>;
    fn preserve_preview(&self, cx: &App) -> bool;
    fn include_in_nav_history(&self) -> bool;
    fn relay_action(&self, action: Box<dyn Action>, window: &mut Window, cx: &mut App);
    // lint: expect(module_cycle)
    fn handle_drop(&self, active_pane: &Pane, dropped: &dyn Any, window: &mut Window, cx: &mut App) -> bool;
    fn tab_extra_context_menu_actions(&self, window: &mut Window, cx: &mut App)
    -> Vec<(SharedString, Box<dyn Action>)>;
    fn can_autosave(&self, cx: &App) -> bool {
        let is_deleted = self.project_entry_ids(cx).is_empty();
        self.is_dirty(cx) && !self.has_conflict(cx) && self.can_save(cx) && !is_deleted
    }
}

pub trait WeakItemHandle: Send + Sync {
    fn id(&self) -> EntityId;
    fn boxed_clone(&self) -> Box<dyn WeakItemHandle>;
    fn upgrade(&self) -> Option<Box<dyn ItemHandle>>;
}

impl dyn ItemHandle {
    pub fn downcast<V: 'static>(&self) -> Option<Entity<V>> {
        self.to_any_view().downcast().ok()
    }

    pub fn act_as<V: 'static>(&self, cx: &App) -> Option<Entity<V>> {
        let t = self.act_as_type(TypeId::of::<V>(), cx)?;
        t.downcast().ok()
    }

    /// The project path of the file this item stands for. `None` for a
    /// multibuffer, whose project path is only the file under its cursor.
    pub(crate) fn single_file_project_path(&self, cx: &App) -> Option<ProjectPath> {
        if self.buffer_kind(cx) == ItemBufferKind::Multibuffer { None } else { self.project_path(cx) }
    }
}

impl<T: Item> ItemHandle for Entity<T> {
    fn item_focus_handle(&self, cx: &App) -> FocusHandle {
        self.read(cx).focus_handle(cx)
    }

    fn tab_content(&self, params: TabContentParams, window: &Window, cx: &App) -> AnyElement {
        self.read(cx).tab_content(params, window, cx)
    }
    fn tab_content_text(&self, detail: usize, cx: &App) -> SharedString {
        self.read(cx).tab_content_text(detail, cx)
    }

    fn suggested_filename(&self, cx: &App) -> SharedString {
        self.read(cx).suggested_filename(cx)
    }

    fn tab_icon(&self, window: &Window, cx: &App) -> Option<Icon> {
        self.read(cx).tab_icon(window, cx)
    }

    fn tab_tooltip_content(&self, cx: &App) -> Option<TabTooltipContent> {
        self.read(cx).tab_tooltip_content(cx)
    }

    fn project_path(&self, cx: &App) -> Option<ProjectPath> {
        <T as Item>::active_project_path(self.read(cx), cx)
    }

    fn project_entry_ids(&self, cx: &App) -> SmallVec<[ProjectEntryId; 3]> {
        let mut result = SmallVec::new();
        self.read(cx).for_each_project_item(cx, &mut |_, item| {
            if let Some(id) = item.entry_id(cx) {
                result.push(id);
            }
        });
        result
    }

    fn project_item_model_ids(&self, cx: &App) -> SmallVec<[EntityId; 3]> {
        let mut result = SmallVec::new();
        self.read(cx).for_each_project_item(cx, &mut |id, _| {
            result.push(id);
        });
        result
    }

    fn for_each_project_item(&self, cx: &App, f: &mut dyn FnMut(EntityId, &dyn project::ProjectItem)) {
        self.read(cx).for_each_project_item(cx, f);
    }

    fn buffer_kind(&self, cx: &App) -> ItemBufferKind {
        self.read(cx).buffer_kind(cx)
    }

    fn boxed_clone(&self) -> Box<dyn ItemHandle> {
        Box::new(self.clone())
    }

    fn added_to_pane(
        &self,
        workspace: &mut Workspace,
        // lint: expect(module_cycle)
        pane: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let weak_item = self.downgrade();
        // lint: expect(module_cycle)
        let history = pane.read(cx).nav_history_for_item(self);
        self.update(cx, |this, cx| {
            this.set_nav_history(history, window, cx);
            this.added_to_workspace(workspace, window, cx);
        });

        if self.to_serializable_item_handle(cx).is_some() {
            workspace.serialize_workspace(window, cx);
        }

        let old_item_pane = workspace.panes_by_item.insert(self.item_id(), pane.downgrade());

        if old_item_pane.is_none() {
            let mut event_subscription =
                Some(cx.subscribe_in(self, window, move |workspace, item: &Entity<T>, event, window, cx| {
                    let Some(pane) = workspace.panes_by_item.get(&item.item_id()).and_then(WeakEntity::upgrade) else {
                        return;
                    };

                    if let Some(item) = item.to_serializable_item_handle(cx)
                        && item.should_serialize(event, cx)
                    {
                        workspace.serialize_workspace(window, cx);
                    }

                    T::to_item_events(event, &mut |event| match event {
                        ItemEvent::CloseItem => {
                            pane.update(cx, |pane, cx| {
                                // lint: expect(module_cycle)
                                pane.close_item_by_id(item.item_id(), crate::SaveIntent::Close, window, cx)
                            })
                            .detach_and_log_err(cx);
                        }

                        ItemEvent::UpdateTab => {
                            workspace.update_item_dirty_state(item, window, cx);

                            pane.update(cx, |_, cx| {
                                // lint: expect(module_cycle)
                                cx.emit(pane::Event::ChangeItemTitle);
                                cx.notify();
                            });
                        }

                        ItemEvent::UpdateActivePath => {
                            if &pane == workspace.active_pane()
                                && pane
                                    .read(cx)
                                    // lint: expect(module_cycle)
                                    .active_item()
                                    .is_some_and(|active_item| active_item.item_id() == item.item_id())
                            {
                                workspace.active_item_path_changed(false, window, cx);
                            }
                        }

                        ItemEvent::Edit => {
                            // lint: expect(module_cycle)
                            pane.update(cx, |pane, cx| pane.handle_item_edit(item.item_id(), cx));
                        }
                    });
                }));

            cx.on_focus_out(&self.read(cx).focus_handle(cx), window, move |workspace, _event, window, cx| {
                if let Some(item) = weak_item.upgrade() {
                    // Only trigger autosave if focus has truly left the item.
                    // If focus is still within the item's hierarchy (e.g., moved to a context menu),
                    // don't trigger autosave to avoid unwanted formatting and cursor jumps.
                    let focus_handle = item.item_focus_handle(cx);
                    if focus_handle.contains_focused(window, cx) {
                        return;
                    }

                    // Add the item to a deferred save list. The actual save will happen when
                    // focus lands on a pane or panel (via handle_pane_focused or
                    // handle_panel_focused), or when the window deactivates.
                    // This avoids saving when opening modals and skips saving if focus
                    // returns to the same item.
                    workspace.deferred_save_items.push(item.downgrade_item());

                    // Defer the flush to ensure all focus events are processed first.
                    // This is needed because on_focus_out fires before handle_pane_focused
                    // when switching items.
                    cx.defer_in(window, |workspace, window, cx| {
                        // Don't flush if a modal is active - the user might return
                        // to the original item when the modal is dismissed.
                        if !workspace.has_active_modal(window, cx) {
                            workspace.flush_deferred_saves(window, cx);
                        }
                    });
                }
            })
            .detach();

            let item_id = self.item_id();
            workspace.update_item_dirty_state(self, window, cx);
            cx.observe_release_in(self, window, move |workspace, _, _, _| {
                workspace.panes_by_item.remove(&item_id);
                event_subscription.take();
            })
            .detach();
        }

        cx.defer_in(window, |workspace, window, cx| {
            workspace.serialize_workspace(window, cx);
        });
    }

    fn deactivated(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |this, cx| this.deactivated(window, cx));
    }

    fn on_removed(&self, cx: &mut App) {
        self.update(cx, |item, cx| item.on_removed(cx));
    }

    fn workspace_deactivated(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |this, cx| this.workspace_deactivated(window, cx));
    }

    fn navigate(&self, data: Arc<dyn Any + Send>, window: &mut Window, cx: &mut App) -> bool {
        self.update(cx, |this, cx| this.navigate(data, window, cx))
    }

    fn item_id(&self) -> EntityId {
        self.entity_id()
    }

    fn to_any_view(&self) -> AnyView {
        self.clone().into()
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.read(cx).is_dirty(cx)
    }

    fn has_running_process(&self, cx: &App) -> bool {
        self.read(cx).has_running_process(cx)
    }

    fn capability(&self, cx: &App) -> Capability {
        self.read(cx).capability(cx)
    }

    fn has_deleted_file(&self, cx: &App) -> bool {
        self.read(cx).has_deleted_file(cx)
    }

    fn has_conflict(&self, cx: &App) -> bool {
        self.read(cx).has_conflict(cx)
    }

    fn can_save(&self, cx: &App) -> bool {
        self.read(cx).can_save(cx)
    }

    fn can_save_as(&self, cx: &App) -> bool {
        self.read(cx).can_save_as(cx)
    }

    fn save(
        &self,
        options: SaveOptions,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        self.update(cx, |item, cx| item.save(options, project, window, cx))
    }

    fn save_as(
        &self,
        project: Entity<Project>,
        path: ProjectPath,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        self.update(cx, |item, cx| item.save_as(project, path, window, cx))
    }

    fn reload(&self, project: Entity<Project>, window: &mut Window, cx: &mut App) -> Task<Result<()>> {
        self.update(cx, |item, cx| item.reload(project, window, cx))
    }

    fn act_as_type<'a>(&'a self, type_id: TypeId, cx: &'a App) -> Option<AnyEntity> {
        self.read(cx).act_as_type(type_id, self, cx)
    }

    fn on_release(&self, cx: &mut App, callback: Box<dyn FnOnce(&mut App) + Send>) -> gpui::Subscription {
        cx.observe_release(self, move |_, cx| callback(cx))
    }

    // lint: expect(module_cycle)
    fn to_searchable_item_handle(&self, cx: &App) -> Option<Box<dyn SearchableItemHandle>> {
        self.read(cx).as_searchable(self, cx)
    }

    fn show_toolbar(&self, cx: &App) -> bool {
        self.read(cx).show_toolbar()
    }

    fn side_card(&self, cx: &App) -> Option<AnyView> {
        self.read(cx).side_card(cx)
    }

    fn is_permanent(&self, cx: &App) -> bool {
        self.read(cx).is_permanent(cx)
    }

    fn pixel_position_of_cursor(&self, cx: &App) -> Option<Point<Pixels>> {
        self.read(cx).pixel_position_of_cursor(cx)
    }

    fn downgrade_item(&self) -> Box<dyn WeakItemHandle> {
        Box::new(self.downgrade())
    }

    fn to_serializable_item_handle(&self, cx: &App) -> Option<Box<dyn SerializableItemHandle>> {
        // lint: expect(module_cycle)
        SerializableItemRegistry::view_to_serializable_item_handle(self.to_any_view(), cx)
    }

    fn preserve_preview(&self, cx: &App) -> bool {
        self.read(cx).preserve_preview(cx)
    }

    fn include_in_nav_history(&self) -> bool {
        T::include_in_nav_history()
    }

    fn relay_action(&self, action: Box<dyn Action>, window: &mut Window, cx: &mut App) {
        self.update(cx, |this, cx| {
            this.focus_handle(cx).focus(window, cx);
            window.dispatch_action(action, cx);
        });
    }

    /// Called when the containing pane receives a drop on the item or the item's tab.
    /// Returns `true` if the item handled it and the pane should skip its default drop behavior.
    // lint: expect(module_cycle)
    fn handle_drop(&self, active_pane: &Pane, dropped: &dyn Any, window: &mut Window, cx: &mut App) -> bool {
        self.update(cx, |this, cx| this.handle_drop(active_pane, dropped, window, cx))
    }

    fn tab_extra_context_menu_actions(
        &self,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<(SharedString, Box<dyn Action>)> {
        self.update(cx, |this, cx| this.tab_extra_context_menu_actions(window, cx))
    }
}

impl From<Box<dyn ItemHandle>> for AnyView {
    fn from(val: Box<dyn ItemHandle>) -> Self {
        val.to_any_view()
    }
}

impl From<&Box<dyn ItemHandle>> for AnyView {
    fn from(val: &Box<dyn ItemHandle>) -> Self {
        val.to_any_view()
    }
}

impl Clone for Box<dyn ItemHandle> {
    fn clone(&self) -> Box<dyn ItemHandle> {
        self.boxed_clone()
    }
}

impl<T: Item> WeakItemHandle for WeakEntity<T> {
    fn id(&self) -> EntityId {
        self.entity_id()
    }

    fn boxed_clone(&self) -> Box<dyn WeakItemHandle> {
        Box::new(self.clone())
    }

    fn upgrade(&self) -> Option<Box<dyn ItemHandle>> {
        self.upgrade().map(|v| Box::new(v) as Box<dyn ItemHandle>)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProjectItemKind(pub &'static str);

pub trait ProjectItem: Item {
    type Item: project::ProjectItem;

    fn project_item_kind() -> Option<ProjectItemKind> {
        None
    }

    fn for_project_item(
        project: Entity<Project>,
        // lint: expect(module_cycle)
        pane: Option<&Pane>,
        item: Entity<Self::Item>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self
    where
        Self: Sized;

    /// A fallback handler, which will be called after [`project::ProjectItem::try_open`] fails,
    /// with the error from that failure as an argument.
    /// Allows to open an item that can gracefully display and handle errors.
    fn for_broken_project_item(
        _abs_path: &Path,
        _e: &anyhow::Error,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<InvalidItemView>
    where
        Self: Sized,
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use ui::Color;

    use super::TabContentParams;

    #[test]
    fn icon_color() {
        let params = |selected: bool, deemphasized: bool| TabContentParams {
            selected,
            deemphasized,
            ..TabContentParams::default()
        };
        assert_eq!(params(true, false).icon_color(), Color::Accent);
        assert_eq!(params(true, true).icon_color(), Color::Muted);
        assert_eq!(params(false, false).icon_color(), Color::Muted);
        assert_eq!(params(false, true).icon_color(), Color::Muted);
    }
}
