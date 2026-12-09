use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use editor::Editor;
use fuzzy::StringMatch;
use fuzzy::StringMatchCandidate;
use gpui::AnyElement;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::DismissEvent;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::SharedString;
use gpui::Styled as _;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui::actions;
use language::Buffer;
use lsp::LanguageServerId;
use lsp::LanguageServerName;
use picker::Picker;
use picker::PickerDelegate;
use project::LspStore;
use project::Project;
use ui::Color;
use ui::Disableable as _;
use ui::HighlightedLabel;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::ListItem;
use ui::ListItemSpacing;
use ui::Toggleable as _;
use ui::h_flex;
use ui::v_flex;
use workspace::ModalView;
use workspace::Workspace;
use workspace::WorkspaceActions;
use worktree::File;

actions!(
    lsp_command_selector,
    [
        pub(crate) Toggle,
        pub ToggleArgumentsFocus,
    ]
);

pub fn init(workspace_actions: &mut WorkspaceActions) {
    LspCommandSelector::register(workspace_actions);
}

struct LspCommandSelector {
    picker: Entity<Picker<LspCommandSelectorDelegate>>,
}

impl LspCommandSelector {
    fn register(workspace_actions: &mut WorkspaceActions) {
        workspace_actions.register_action_if(has_active_editor, |workspace, _: &Toggle, window, cx| {
            Self::toggle(workspace, window, cx);
        });
    }

    fn toggle(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        let Some(buffer) = active_buffer(workspace, cx) else {
            cx.propagate();
            return;
        };
        let project = workspace.project();
        let commands = available_commands(&buffer, project, cx).collect::<BTreeSet<_>>();
        if commands.is_empty() {
            cx.propagate();
            return;
        }
        let lsp_store = project.read(cx).lsp_store();
        workspace.toggle_modal(window, cx, move |window, cx| LspCommandSelector::new(lsp_store, commands, window, cx));
    }

    fn new(
        lsp_store: Entity<LspStore>,
        commands: BTreeSet<AvailableCommand>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let arguments_editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text(
                "JSON arguments (42, {\"key\": \"value\"}, …) or plain text for one string",
                window,
                cx,
            );
            editor
        });
        let delegate = LspCommandSelectorDelegate::new(cx.entity().downgrade(), lsp_store, arguments_editor, commands);
        let picker = cx.new(|cx| Picker::uniform_list(delegate, window, cx));
        Self { picker }
    }

    fn toggle_arguments_focus(&mut self, _: &ToggleArgumentsFocus, window: &mut Window, cx: &mut Context<Self>) {
        let arguments_focus_handle = self.picker.read(cx).delegate.arguments_editor.focus_handle(cx);
        if arguments_focus_handle.contains_focused(window, cx) {
            let picker_focus_handle = self.picker.focus_handle(cx);
            window.focus(&picker_focus_handle, cx);
        } else {
            window.focus(&arguments_focus_handle, cx);
        }
    }
}

static LSP_COMMAND_SELECTOR_ACTIONS: std::sync::LazyLock<gpui::ActionTable<LspCommandSelector>> =
    std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<LspCommandSelector>::default();
        t.add(LspCommandSelector::toggle_arguments_focus);
        t
    });

impl Render for LspCommandSelector {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .key_context("LspCommandSelector")
            .action_table(&cx.entity(), &LSP_COMMAND_SELECTOR_ACTIONS)
            .child(self.picker.clone())
    }
}

impl Focusable for LspCommandSelector {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.picker.focus_handle(cx)
    }
}

impl EventEmitter<DismissEvent> for LspCommandSelector {}
impl ModalView for LspCommandSelector {}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct AvailableCommand {
    server_name: LanguageServerName,
    server_id: LanguageServerId,
    command: SharedString,
}

enum Execution {
    Idle,
    Running { _task: Task<()> },
    Failed(SharedString),
}

struct LspCommandSelectorDelegate {
    selector: WeakEntity<LspCommandSelector>,
    lsp_store: Entity<LspStore>,
    arguments_editor: Entity<Editor>,
    commands: Arc<[AvailableCommand]>,
    execution: Execution,
    candidates: Arc<[StringMatchCandidate]>,
    matches: Vec<StringMatch>,
    selected_index: usize,
}

impl LspCommandSelectorDelegate {
    fn new(
        selector: WeakEntity<LspCommandSelector>,
        lsp_store: Entity<LspStore>,
        arguments_editor: Entity<Editor>,
        commands: BTreeSet<AvailableCommand>,
    ) -> Self {
        let commands = commands.into_iter().collect::<Arc<[_]>>();
        let candidates = commands
            .iter()
            .enumerate()
            .map(|(index, command)| StringMatchCandidate::new(index, &command.command))
            .collect::<Arc<[_]>>();
        Self {
            selector,
            lsp_store,
            arguments_editor,
            commands,
            execution: Execution::Idle,
            candidates,
            matches: Vec::new(),
            selected_index: 0,
        }
    }

    const fn is_executing(&self) -> bool {
        matches!(self.execution, Execution::Running { .. })
    }

    fn parse_arguments(&self, cx: &App) -> Vec<serde_json::Value> {
        let arguments_text = self.arguments_editor.read(cx).text(cx);
        let trimmed_arguments = arguments_text.trim();
        if trimmed_arguments.is_empty() {
            return Vec::new();
        }
        serde_json::Deserializer::from_str(trimmed_arguments)
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .unwrap_or_else(|_| vec![serde_json::Value::String(trimmed_arguments.to_owned())])
    }
}

impl PickerDelegate for LspCommandSelectorDelegate {
    type ListItem = ListItem;

    fn placeholder_text(&self, _window: &mut Window, _cx: &mut App) -> Arc<str> {
        "Select a language server command…".into()
    }

    fn match_count(&self) -> usize {
        self.matches.len()
    }

    fn can_select(&self, ix: usize, _window: &mut Window, _cx: &mut Context<Picker<Self>>) -> bool {
        !self.is_executing() && self.matches.get(ix).is_some()
    }

    fn has_another_open_menu(&self, window: &Window, cx: &App) -> bool {
        self.arguments_editor.focus_handle(cx).contains_focused(window, cx)
    }

    fn confirm(&mut self, _: bool, window: &mut Window, cx: &mut Context<Picker<Self>>) {
        if self.is_executing() {
            return;
        }
        let Some(mat) = self.matches.get(self.selected_index) else {
            return;
        };
        let Some(command) = self.commands.get(mat.candidate_id).cloned() else {
            return;
        };
        let arguments = self.parse_arguments(cx);
        let task = self.lsp_store.update(cx, |lsp_store, cx| {
            lsp_store.execute_lsp_command(command.server_id, command.command.to_string(), arguments, cx)
        });
        self.arguments_editor.update(cx, |editor, _| editor.set_read_only(true));
        let task = cx.spawn_in(window, async move |picker, cx| {
            let execution = match task.await {
                Ok(result) => {
                    if let Some(result) = result {
                        log::info!("LSP command {} returned {result}", command.command);
                    }
                    Execution::Idle
                }
                Err(error) => {
                    let error = format!("Failed to execute LSP command {}: {error:#}", command.command);
                    log::error!("{error:#}");
                    Execution::Failed(SharedString::from(error))
                }
            };
            picker
                .update_in(cx, |picker, window, cx| {
                    let succeeded = matches!(execution, Execution::Idle);
                    picker.delegate.execution = execution;
                    picker.delegate.arguments_editor.update(cx, |editor, _| editor.set_read_only(false));
                    cx.notify();
                    if succeeded {
                        picker.delegate.dismissed(window, cx);
                    }
                })
                .ok();
        });
        self.execution = Execution::Running { _task: task };
        cx.notify();
    }

    fn dismissed(&mut self, _: &mut Window, cx: &mut Context<Picker<Self>>) {
        self.selector.update(cx, |_, cx| cx.emit(DismissEvent)).ok();
    }

    fn selected_index(&self) -> usize {
        self.selected_index
    }

    fn set_selected_index(&mut self, ix: usize, _window: &mut Window, _: &mut Context<Picker<Self>>) {
        self.selected_index = ix;
    }

    fn update_matches(&mut self, query: String, window: &mut Window, cx: &mut Context<Picker<Self>>) -> Task<()> {
        let background = cx.background_executor().clone();
        let candidates = Arc::clone(&self.candidates);
        cx.spawn_in(window, async move |picker, cx| {
            let matches = if query.is_empty() {
                candidates
                    .iter()
                    .enumerate()
                    .map(|(index, candidate)| StringMatch {
                        candidate_id: index,
                        string: candidate.string.clone(),
                        positions: Vec::new(),
                        score: 0.0,
                    })
                    .collect()
            } else {
                fuzzy::match_strings_async(
                    &candidates,
                    &query,
                    fuzzy::Case::Ignore,
                    fuzzy::LengthPenalty::On,
                    100,
                    &AtomicBool::new(false),
                    background,
                )
                .await
            };

            picker
                .update_in(cx, |picker, window, cx| {
                    picker.delegate.matches = matches;
                    picker.set_selected_index(0, None, false, window, cx);
                    cx.notify();
                })
                .ok();
        })
    }

    fn render_match(
        &self,
        ix: usize,
        selected: bool,
        _: &mut Window,
        _: &mut Context<Picker<Self>>,
    ) -> Option<Self::ListItem> {
        let mat = self.matches.get(ix)?;
        let command = self.commands.get(mat.candidate_id)?;
        Some(
            ListItem::new(ix)
                .inset(true)
                .spacing(ListItemSpacing::Sparse)
                .toggle_state(selected)
                .disabled(self.is_executing())
                .child(HighlightedLabel::new(mat.string.clone(), mat.positions.clone()))
                .end_slot(Label::new(command.server_name.0.clone()).size(LabelSize::Small).color(Color::Muted)),
        )
    }

    fn render_footer(&self, _window: &mut Window, cx: &mut Context<Picker<Self>>) -> Option<AnyElement> {
        Some(
            v_flex()
                .p_2()
                .gap_1()
                .border_t_1()
                .border_color(theme::theme().colors().border_variant)
                .child(
                    h_flex()
                        .gap_2()
                        .justify_between()
                        .child(Label::new("Arguments").size(LabelSize::Small).color(Color::Muted))
                        .child(
                            h_flex()
                                .gap_1()
                                .child(ui::KeyBinding::for_action_in(
                                    &ToggleArgumentsFocus,
                                    &self.arguments_editor.focus_handle(cx),
                                    cx,
                                ))
                                .child(Label::new("to switch focus").size(LabelSize::Small).color(Color::Muted)),
                        ),
                )
                .child(self.arguments_editor.clone())
                .map(|footer| match &self.execution {
                    Execution::Idle => footer,
                    Execution::Running { .. } => {
                        footer.child(Label::new("Executing command…").size(LabelSize::Small).color(Color::Muted))
                    }
                    Execution::Failed(error) => {
                        footer.child(Label::new(error.clone()).size(LabelSize::Small).color(Color::Error))
                    }
                })
                .into_any_element(),
        )
    }
}

/// Whether a language server of the active buffer offers any command.
/// Whether the buffer's servers offer commands is resolved by the handler, not per frame.
fn has_active_editor(workspace: &Workspace, cx: &App) -> bool {
    workspace.active_item(cx).is_some_and(|item| item.act_as::<Editor>(cx).is_some())
}

fn active_buffer(workspace: &Workspace, cx: &App) -> Option<Entity<Buffer>> {
    let editor = workspace.active_item(cx)?.act_as::<Editor>(cx)?;
    let editor = editor.read(cx);
    editor.buffer().read(cx).as_singleton().or_else(|| editor.active_buffer(cx))
}

fn available_commands<'a>(
    buffer: &Entity<Buffer>,
    project: &Entity<Project>,
    cx: &'a App,
) -> impl Iterator<Item = AvailableCommand> + 'a {
    let project = project.read(cx);
    let lsp_store = project.lsp_store().read(cx);
    let buffer = buffer.read(cx);
    let adapters = buffer.language().map_or_default(|language| project.languages().lsp_adapters(&language.name()));
    let worktree_owning_servers = File::from_dyn(buffer.file())
        .and_then(|file| project.worktree_for_id(file.worktree_id(cx), cx))
        .map(|worktree| worktree.read(cx))
        .filter(|worktree| worktree.is_visible())
        .map(|worktree| worktree.id());
    let opened_in_servers = lsp_store.language_server_ids_for_opened_buffer(buffer.buffer_id());
    project
        .language_server_statuses(cx)
        .filter(move |(server_id, status)| {
            adapters.iter().any(|adapter| adapter.name() == status.name)
                && match (opened_in_servers, worktree_owning_servers, status.worktree) {
                    (Some(server_ids), _, _) => server_ids.contains(server_id),
                    (None, Some(buffer_worktree), Some(server_worktree)) => buffer_worktree == server_worktree,
                    (None, _, _) => true,
                }
        })
        .filter_map(move |(server_id, status)| {
            let provider = lsp_store.lsp_server_capabilities.get(&server_id)?.execute_command_provider.as_ref()?;
            Some((server_id, status.name.clone(), &provider.commands))
        })
        .flat_map(|(server_id, server_name, commands)| {
            commands.iter().map(move |command| AvailableCommand {
                server_name: server_name.clone(),
                server_id,
                command: SharedString::from(command.clone()),
            })
        })
}
