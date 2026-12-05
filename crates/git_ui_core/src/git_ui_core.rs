use std::rc::Rc;

use gpui::AnyView;
use gpui::App;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::Global;
use gpui::IntoElement;
use gpui::ManagedView;
use gpui::Render;
use gpui::Subscription;
use gpui::WeakEntity;
use gpui::Window;
use project::ProjectPath;
use project::git_store::Repository;
use workspace::Workspace;

pub mod file_diff_view;
pub mod notifications;
mod worktree_names;
pub mod worktree_picker;
pub mod worktree_service;

/// The concrete picker lives in a higher-level crate that installs a builder via
/// [`set_branch_picker_builder`], so consumers don't depend on it.
pub struct GitPickerPopover {
    view: AnyView,
    focus_handle: FocusHandle,
    _dismiss_subscription: Subscription,
}

impl GitPickerPopover {
    pub fn new<V: ManagedView>(view: Entity<V>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: view.focus_handle(cx),
            _dismiss_subscription: cx.subscribe(&view, |_, _, _: &DismissEvent, cx| cx.emit(DismissEvent)),
            view: view.into(),
        }
    }
}

impl EventEmitter<DismissEvent> for GitPickerPopover {}

impl Focusable for GitPickerPopover {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for GitPickerPopover {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.view.clone()
    }
}

type BranchPickerBuilder =
    dyn Fn(WeakEntity<Workspace>, Option<Entity<Repository>>, &mut Window, &mut App) -> Entity<GitPickerPopover>;

struct BranchPickerBuilderGlobal(Rc<BranchPickerBuilder>);

impl Global for BranchPickerBuilderGlobal {}

pub fn set_branch_picker_builder(
    builder: impl Fn(WeakEntity<Workspace>, Option<Entity<Repository>>, &mut Window, &mut App) -> Entity<GitPickerPopover>
    + 'static,
    cx: &mut App,
) {
    cx.set_global(BranchPickerBuilderGlobal(Rc::new(builder)));
}

pub fn build_branch_picker(
    workspace: WeakEntity<Workspace>,
    repository: Option<Entity<Repository>>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<GitPickerPopover>> {
    let builder = Rc::clone(&cx.try_global::<BranchPickerBuilderGlobal>()?.0);
    Some(builder(workspace, repository, window, cx))
}

type FileHistoryOpener = dyn Fn(&mut Workspace, &ProjectPath, &mut Window, &mut Context<Workspace>);

struct FileHistoryOpenerGlobal(Rc<FileHistoryOpener>);

impl Global for FileHistoryOpenerGlobal {}

pub fn set_file_history_opener(
    opener: impl Fn(&mut Workspace, &ProjectPath, &mut Window, &mut Context<Workspace>) + 'static,
    cx: &mut App,
) {
    cx.set_global(FileHistoryOpenerGlobal(Rc::new(opener)));
}

/// Opens the file history view for `path`, if an opener was installed via
/// [`set_file_history_opener`].
pub fn open_file_history(
    workspace: &mut Workspace,
    path: &ProjectPath,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(opener) = cx.try_global::<FileHistoryOpenerGlobal>().map(|opener| Rc::clone(&opener.0)) else {
        return;
    };
    opener(workspace, path, window, cx);
}
