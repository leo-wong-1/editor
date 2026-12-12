use std::cell::RefCell;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::fmt;
use std::fmt::Debug;
use std::fmt::Formatter;
use std::path::Path;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use std::time::Instant;

use editor::Editor;
use editor::EditorEvent;
use exception::Exception;
use gpui::Anchor;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::FluentBuilder as _;
use gpui::InteractiveElement as _;
use gpui::IntoElement as _;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::SharedString;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui::actions;
use gpui::div;
use language::BinaryStatus;
use language::LanguageServerStatusUpdate;
use language::ServerHealth;
use lsp::LanguageServerId;
use lsp::LanguageServerName;
use lsp::LanguageServerSelector;
use path::PathExt as _;
use path::rel_path::RelPath;
use project::LspStore;
use project::LspStoreEvent;
use project::lsp_store::log_store::GlobalLogStore;
use rustc_hash::FxHashSet;
use sysinfo::Pid;
use sysinfo::ProcessRefreshKind;
use sysinfo::RefreshKind;
use sysinfo::System;
use text::BufferId;
use ui::ButtonCommon as _;
use ui::Color;
use ui::ContextMenu;
use ui::ContextMenuEntry;
use ui::Icon;
use ui::IconButton;
use ui::IconSize;
use ui::Indicator;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::PopoverMenu;
use ui::PopoverMenuHandle;
use ui::Tooltip;
use ui::h_flex;
use ui::rems_from_px;
use ui::v_flex;
use workspace::StatusItemView;
use workspace::Workspace;
use workspace::WorkspaceActions;
use worktree::Worktree;

use crate::lsp_log_view;

actions!(
    lsp_tool,
    [
        /// Toggles the language server tool menu.
        pub ToggleMenu
    ]
);

pub struct LspButton {
    server_state: Entity<LanguageServerState>,
    popover_menu_handle: PopoverMenuHandle<ContextMenu>,
    lsp_menu: Option<Entity<ContextMenu>>,
    lsp_menu_refresh: Task<()>,
}

struct LanguageServerState {
    items: Vec<LspMenuItem>,
    workspace: WeakEntity<Workspace>,
    lsp_store: WeakEntity<LspStore>,
    active_editor: Option<ActiveEditor>,
    language_servers: LanguageServers,
    process_memory_cache: Rc<RefCell<ProcessMemoryCache>>,
}

impl Debug for LanguageServerState {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("LanguageServerState")
            .field("items", &self.items)
            .field("workspace", &self.workspace)
            .field("lsp_store", &self.lsp_store)
            .field("active_editor", &self.active_editor)
            .field("language_servers", &self.language_servers)
            .finish_non_exhaustive()
    }
}

const PROCESS_MEMORY_CACHE_DURATION: Duration = Duration::from_secs(5);

struct ProcessMemoryCache {
    system: System,
    memory_usage: HashMap<u32, u64>,
    last_refresh: Option<Instant>,
}

impl ProcessMemoryCache {
    fn new() -> Self {
        Self {
            system: System::new().expect("System::new is infallible on macOS"),
            memory_usage: HashMap::new(),
            last_refresh: None,
        }
    }

    fn get_memory_usage(&mut self, process_id: u32) -> u64 {
        let cache_expired = self.last_refresh.is_none_or(|last| last.elapsed() >= PROCESS_MEMORY_CACHE_DURATION);

        if cache_expired {
            let refresh_kind =
                RefreshKind::nothing().with_processes(ProcessRefreshKind::nothing().without_tasks().with_memory());
            self.system.refresh_specifics(refresh_kind);
            self.memory_usage.clear();
            self.last_refresh = Some(Instant::now());
        }

        if let Some(&memory) = self.memory_usage.get(&process_id) {
            return memory;
        }

        let root_pid = Pid::from_u32(process_id);

        let parent_map: HashMap<Pid, Pid> =
            self.system.processes().iter().filter_map(|(&pid, process)| Some((pid, process.parent()?))).collect();

        let total_memory = self
            .system
            .processes()
            .iter()
            .filter(|(pid, _)| self.is_descendant_of(**pid, root_pid, &parent_map))
            .map(|(_, process)| process.memory())
            .sum();

        self.memory_usage.insert(process_id, total_memory);
        total_memory
    }

    fn is_descendant_of(&self, pid: Pid, root_pid: Pid, parent_map: &HashMap<Pid, Pid>) -> bool {
        let mut current = pid;
        let mut visited = FxHashSet::default();
        while current != root_pid {
            if !visited.insert(current) {
                return false;
            }
            match parent_map.get(&current) {
                Some(&parent) => current = parent,
                None => return false,
            }
        }
        true
    }
}

struct ActiveEditor {
    editor: WeakEntity<Editor>,
    _editor_subscription: Subscription,
    editor_buffers: FxHashSet<BufferId>,
}

impl Debug for ActiveEditor {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("ActiveEditor")
            .field("editor", &self.editor)
            .field("editor_buffers", &self.editor_buffers)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default, Clone)]
struct LanguageServers {
    health_statuses: HashMap<LanguageServerId, LanguageServerHealthStatus>,
    binary_statuses: HashMap<LanguageServerName, LanguageServerBinaryStatus>,
    servers_per_buffer_abs_path: HashMap<PathBuf, ServersForPath>,
    /// Where removed servers last ran, so stopped servers stay listed and can be restarted.
    removed_server_worktrees: HashMap<LanguageServerName, (WeakEntity<Worktree>, LanguageServerId)>,
}

#[derive(Debug, Clone)]
struct ServersForPath {
    servers: HashMap<LanguageServerId, Option<LanguageServerName>>,
    worktree: Option<WeakEntity<Worktree>>,
}

#[derive(Debug, Clone)]
struct LanguageServerHealthStatus {
    name: LanguageServerName,
    health: Option<(Option<SharedString>, ServerHealth)>,
}

#[derive(Debug, Clone)]
struct LanguageServerBinaryStatus {
    status: BinaryStatus,
    message: Option<SharedString>,
}

#[derive(Debug, Clone)]
struct ServerInfo {
    name: LanguageServerName,
    id: LanguageServerId,
    health: Option<ServerHealth>,
    binary_status: Option<LanguageServerBinaryStatus>,
    message: Option<SharedString>,
}

#[derive(Default, Clone)]
struct ServerMetadata {
    server_version: Option<SharedString>,
    binary_display_path: Option<SharedString>,
    process_id: Option<u32>,
}

impl ServerInfo {
    const fn server_selector(&self) -> LanguageServerSelector {
        LanguageServerSelector::Id(self.id)
    }

    fn can_stop(&self) -> bool {
        self.binary_status
            .as_ref()
            .is_none_or(|status| matches!(status.status, BinaryStatus::None | BinaryStatus::Starting))
    }
}

impl LanguageServerHealthStatus {
    fn health(&self) -> Option<ServerHealth> {
        self.health.as_ref().map(|(_, health)| *health)
    }

    fn message(&self) -> Option<SharedString> {
        let (message, _) = self.health.as_ref()?;
        message.clone()
    }
}

impl LanguageServerState {
    fn fill_menu(&self, mut menu: ContextMenu, cx: &mut Context<Self>) -> ContextMenu {
        let lsp_logs = cx.try_global::<GlobalLogStore>().map(|lsp_logs| lsp_logs.0.clone());
        let Some(lsp_logs) = lsp_logs else {
            return menu;
        };

        let server_metadata = self
            .lsp_store
            .update(cx, |lsp_store, _| {
                lsp_store
                    .language_server_statuses()
                    .map(|(server_id, status)| {
                        (
                            server_id,
                            ServerMetadata {
                                server_version: status.server_readable_version.clone(),
                                binary_display_path: status.binary.as_ref().map(tooltip_for_server_binary),
                                process_id: status.process_id,
                            },
                        )
                    })
                    .collect::<HashMap<_, _>>()
            })
            .unwrap_or_default();

        let process_memory_cache = Rc::clone(&self.process_memory_cache);

        let mut first_button_encountered = false;
        for item in &self.items {
            if let LspMenuItem::ToggleServersButton { restart } = item {
                let label = if *restart { "Restart All Servers" } else { "Stop All Servers" };

                let restart = *restart;

                let button = ContextMenuEntry::new(label).handler({
                    let state = cx.entity();
                    move |_, cx| {
                        let lsp_store = state.read(cx).lsp_store.clone();
                        lsp_store
                            .update(cx, |lsp_store, cx| {
                                if restart {
                                    lsp_store.restart_all_language_servers(cx);
                                } else {
                                    lsp_store.stop_all_language_servers(cx);
                                }
                            })
                            .ok();
                    }
                });

                if !first_button_encountered {
                    menu = menu.separator();
                    first_button_encountered = true;
                }

                menu = menu.item(button);
                continue;
            } else if let LspMenuItem::Header { header, separator } = item {
                menu = menu.when(*separator, ContextMenu::separator).when_some(header.as_ref(), ContextMenu::header);
                continue;
            }

            let Some(server_info) = item.server_info() else {
                continue;
            };
            let server_selector = server_info.server_selector();
            let has_logs = self.workspace.upgrade().is_some_and(|workspace| {
                let project = workspace.read(cx).project();
                lsp_logs.read(cx).has_server_logs(&server_selector, &project.downgrade())
            });

            let (status_color, status_label) = server_info
                .binary_status
                .as_ref()
                .and_then(|binary_status| binary_status_label(&binary_status.status))
                .or_else(|| {
                    Some(match server_info.health? {
                        ServerHealth::Ok => (Color::Success, "Running"),
                        ServerHealth::Warning => (Color::Warning, "Warning"),
                        ServerHealth::Error => (Color::Error, "Error"),
                    })
                })
                .unwrap_or((Color::Success, "Running"));

            let message =
                server_info.message.as_ref().or_else(|| server_info.binary_status.as_ref()?.message.as_ref()).cloned();

            let ServerMetadata { server_version, binary_display_path, process_id } =
                server_metadata.get(&server_info.id).cloned().unwrap_or_default();

            let server_message = message.clone();

            let submenu_server_name = server_info.name.clone();
            let submenu_server_info = server_info.clone();

            menu = menu.submenu_with_colored_icon(server_info.name.0.clone(), icons::CIRCLE, status_color, {
                let lsp_logs = lsp_logs.clone();
                let workspace = self.workspace.clone();
                let lsp_store = self.lsp_store.clone();
                let state = cx.entity().downgrade();
                let can_stop = submenu_server_info.can_stop();
                let process_memory_cache = Rc::clone(&process_memory_cache);

                move |menu, _window, _cx| {
                    let mut submenu = menu;

                    if let Some(ref message) = message {
                        let workspace_for_message = workspace.clone();
                        let message_for_handler = message.clone();
                        let server_name_for_message = submenu_server_name.clone();
                        submenu = submenu.entry("View Message", None, move |window, cx| {
                            let Some(create_buffer) = workspace_for_message
                                .update(cx, |workspace, cx| {
                                    workspace.project().update(cx, |project, cx| project.create_buffer(None, false, cx))
                                })
                                .ok()
                            else {
                                return;
                            };

                            let window_handle = window.window_handle();
                            let workspace = workspace_for_message.clone();
                            let message = message_for_handler.clone();
                            let server_name = server_name_for_message.clone();
                            cx.spawn(async move |cx| {
                                let buffer = create_buffer.await?;
                                buffer.update(cx, |buffer, cx| {
                                    buffer.edit(
                                        [(0..0, format!("Language server {server_name}:\n\n{message}"))],
                                        None,
                                        cx,
                                    );
                                    buffer.set_capability(language::Capability::ReadOnly, cx);
                                });

                                workspace.update(cx, |workspace, cx| {
                                    window_handle.update(cx, |_, window, cx| {
                                        workspace.add_item_to_active_pane(
                                            Box::new(cx.new(|cx| {
                                                let mut editor = Editor::single_file(buffer, None, window, cx);
                                                editor.set_read_only(true);
                                                editor
                                            })),
                                            None,
                                            true,
                                            window,
                                            cx,
                                        );
                                    })
                                })??;

                                Ok::<_, Exception>(())
                            })
                            .detach();
                        });
                    }

                    if has_logs {
                        let lsp_logs_for_debug = lsp_logs.clone();
                        let workspace_for_debug = workspace.clone();
                        let server_selector_for_debug = server_selector.clone();
                        submenu = submenu.entry("View Logs", None, move |window, cx| {
                            lsp_log_view::open(
                                &lsp_logs_for_debug,
                                workspace_for_debug.clone(),
                                server_selector_for_debug.clone(),
                                window,
                                cx,
                            );
                        });
                    }

                    let state_for_restart = state.clone();
                    let workspace_for_restart = workspace.clone();
                    let lsp_store_for_restart = lsp_store.clone();
                    let server_name_for_restart = submenu_server_name.clone();
                    submenu = submenu.entry("Restart Server", None, move |_window, cx| {
                        let Some(workspace) = workspace_for_restart.upgrade() else {
                            return;
                        };

                        let project = workspace.read(cx).project().clone();
                        let buffer_store = project.read(cx).buffer_store().clone();

                        let buffers = state_for_restart
                            .update(cx, |state, cx| {
                                let server_buffers = state
                                    .language_servers
                                    .servers_per_buffer_abs_path
                                    .iter()
                                    .filter_map(|(abs_path, servers)| {
                                        // Check if this server is associated with this path
                                        let has_server = servers
                                            .servers
                                            .values()
                                            .any(|name| name.as_ref() == Some(&server_name_for_restart));

                                        if !has_server {
                                            return None;
                                        }

                                        let worktree = servers.worktree.as_ref()?.upgrade()?;
                                        let worktree_ref = worktree.read(cx);
                                        let relative_path = abs_path.strip_prefix(worktree_ref.abs_path()).ok()?;
                                        let relative_path = match RelPath::new(relative_path) {
                                            Ok(relative_path) => relative_path,
                                            Err(error) => {
                                                log::error!("{error:#}");
                                                return None;
                                            }
                                        };
                                        let entry = worktree_ref.entry_for_path(&relative_path)?;
                                        let project_path = project.read(cx).path_for_entry(entry.id, cx)?;

                                        buffer_store.read(cx).get_by_path(&project_path)
                                    })
                                    .collect::<Vec<_>>();

                                if server_buffers.is_empty() {
                                    // A stopped server has no tracked buffers; the name selector limits the
                                    // restart to it.
                                    buffer_store.read(cx).buffers().collect()
                                } else {
                                    server_buffers
                                }
                            })
                            .unwrap_or_default();

                        if !buffers.is_empty() {
                            lsp_store_for_restart
                                .update(cx, |lsp_store, cx| {
                                    lsp_store.restart_language_servers_for_buffers(
                                        buffers,
                                        FxHashSet::from_iter([LanguageServerSelector::Name(
                                            server_name_for_restart.clone(),
                                        )]),
                                        cx,
                                    );
                                })
                                .ok();
                        }
                    });

                    if can_stop {
                        let lsp_store_for_stop = lsp_store.clone();
                        let server_selector_for_stop = server_selector.clone();

                        submenu = submenu.entry("Stop Server", None, move |_window, cx| {
                            lsp_store_for_stop
                                .update(cx, |lsp_store, cx| {
                                    let task = lsp_store.stop_language_servers_for_buffers(
                                        &[],
                                        FxHashSet::from_iter([server_selector_for_stop.clone()]),
                                        cx,
                                    );
                                    cx.spawn(async move |_, _| {
                                        if let Err(error) = task.await {
                                            log::error!("{error:#}");
                                        }
                                    })
                                    .detach();
                                })
                                .ok();
                        });
                    }

                    submenu = submenu.separator().custom_row({
                        let binary_display_path = binary_display_path.clone();
                        let server_version = server_version.clone();
                        let server_message = server_message.clone();
                        let process_memory_cache = Rc::clone(&process_memory_cache);
                        move |_, _| {
                            let memory_usage =
                                process_id.map(|pid| process_memory_cache.borrow_mut().get_memory_usage(pid));

                            let memory_label = memory_usage.map(|bytes| {
                                if bytes >= 1024 * 1024 * 1024 {
                                    format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
                                } else {
                                    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
                                }
                            });

                            let version_label = server_version.as_ref().map(|v| format!("v{}", v.as_ref()));

                            let separator_color = theme::theme().colors().icon_disabled.opacity(0.8);

                            v_flex()
                                .id("metadata-container")
                                .gap_1()
                                .when_some(server_message.as_ref(), |this, _| this.w(rems_from_px(240_f32)))
                                .child(
                                    h_flex()
                                        .ml_neg_1()
                                        .gap_1()
                                        .child(Icon::new(icons::CIRCLE).color(status_color).size(IconSize::Small))
                                        .child(Label::new(status_label).size(LabelSize::Small).color(Color::Muted))
                                        .when_some(version_label.as_ref(), |row, version| {
                                            row.child(
                                                Icon::new(icons::DASH)
                                                    .color(Color::Custom(separator_color))
                                                    .size(IconSize::XSmall),
                                            )
                                            .child(Label::new(version).size(LabelSize::Small).color(Color::Muted))
                                        })
                                        .when_some(memory_label.as_ref(), |row, memory| {
                                            row.child(
                                                Icon::new(icons::DASH)
                                                    .color(Color::Custom(separator_color))
                                                    .size(IconSize::XSmall),
                                            )
                                            .child(Label::new(memory).size(LabelSize::Small).color(Color::Muted))
                                        }),
                                )
                                .when_some(server_message.clone(), |container, message| {
                                    container.child(Label::new(message).color(Color::Muted).size(LabelSize::Small))
                                })
                                .when_some(binary_display_path.clone(), |el, path| el.tooltip(Tooltip::text(path)))
                                .into_any_element()
                        }
                    });

                    submenu
                }
            });
        }
        menu
    }
}

fn tooltip_for_server_binary(server_binary: &lsp::LanguageServerBinary) -> SharedString {
    let runtime = server_binary
        .path
        .file_name()
        .and_then(|name| ["node", "python"].into_iter().find(|runtime| name.to_string_lossy().starts_with(runtime)));

    let target_path = runtime
        .and_then(|_runtime| server_binary.arguments.iter().find(|arg| !arg.to_string_lossy().starts_with('-')))
        .map_or(server_binary.path.as_path(), Path::new);

    let display_path = path::normalize(&target_path.compact().to_string_lossy());

    match runtime {
        Some(runtime) => format!("{display_path} ({runtime})").into(),
        None => display_path.into(),
    }
}

const fn binary_status_label(status: &BinaryStatus) -> Option<(Color, &'static str)> {
    match status {
        BinaryStatus::None => None,
        BinaryStatus::Starting => Some((Color::Modified, "Starting…")),
        BinaryStatus::Stopping | BinaryStatus::Stopped => Some((Color::Disabled, "Stopped")),
        BinaryStatus::NotInstalled { .. } => Some((Color::Disabled, "Not Installed")),
        BinaryStatus::Failed { .. } => Some((Color::Error, "Error")),
    }
}

impl LanguageServers {
    fn update_binary_status(&mut self, binary_status: BinaryStatus, message: Option<&str>, name: LanguageServerName) {
        let binary_status_message = message.map(SharedString::new);
        if matches!(
            binary_status,
            BinaryStatus::Stopped | BinaryStatus::NotInstalled { .. } | BinaryStatus::Failed { .. }
        ) {
            self.health_statuses.retain(|_, server| server.name != name);
        }
        self.binary_statuses
            .insert(name, LanguageServerBinaryStatus { status: binary_status, message: binary_status_message });
    }

    fn update_server_health(
        &mut self,
        id: LanguageServerId,
        health: ServerHealth,
        message: Option<&str>,
        name: Option<LanguageServerName>,
    ) {
        if let Some(state) = self.health_statuses.get_mut(&id) {
            state.health = Some((message.map(SharedString::new), health));
            if let Some(name) = name {
                state.name = name;
            }
        } else if let Some(name) = name {
            self.health_statuses.insert(
                id,
                LanguageServerHealthStatus { health: Some((message.map(SharedString::new), health)), name },
            );
        }
    }

    fn is_empty(&self) -> bool {
        self.binary_statuses.is_empty() && self.health_statuses.is_empty()
    }

    /// Ties a server to the buffer's worktree, which is where the menu lists it. Servers that
    /// never start (not installed, failed) are only known by this.
    fn register_for_buffer(
        &mut self,
        buffer_abs_path: PathBuf,
        worktree: Option<WeakEntity<Worktree>>,
        server_id: LanguageServerId,
        name: Option<LanguageServerName>,
    ) {
        let entry = self
            .servers_per_buffer_abs_path
            .entry(buffer_abs_path)
            .or_insert_with(|| ServersForPath { servers: HashMap::default(), worktree: None });
        entry.servers.insert(server_id, name);
        if worktree.is_some() {
            entry.worktree = worktree;
        }
    }

    /// `binary_statuses` is kept: it is keyed by name and shared across restarts to
    /// drive the "Downloading… → Starting…" status.
    fn remove_server(&mut self, server_id: LanguageServerId) {
        self.health_statuses.remove(&server_id);
        for servers_for_path in self.servers_per_buffer_abs_path.values() {
            if let Some(Some(name)) = servers_for_path.servers.get(&server_id)
                && let Some(worktree) = &servers_for_path.worktree
            {
                self.removed_server_worktrees.insert(name.clone(), (worktree.clone(), server_id));
            }
        }
        self.servers_per_buffer_abs_path.retain(|_, servers_for_path| {
            servers_for_path.servers.remove(&server_id);
            !servers_for_path.servers.is_empty()
        });
    }
}

#[derive(Debug)]
enum ServerData<'a> {
    WithHealthCheck {
        server_id: LanguageServerId,
        health: &'a LanguageServerHealthStatus,
        binary_status: Option<&'a LanguageServerBinaryStatus>,
    },
    WithBinaryStatus {
        server_id: LanguageServerId,
        server_name: &'a LanguageServerName,
        binary_status: &'a LanguageServerBinaryStatus,
    },
}

#[derive(Debug)]
enum LspMenuItem {
    WithHealthCheck {
        server_id: LanguageServerId,
        health: LanguageServerHealthStatus,
        binary_status: Option<LanguageServerBinaryStatus>,
    },
    WithBinaryStatus {
        server_id: LanguageServerId,
        server_name: LanguageServerName,
        binary_status: LanguageServerBinaryStatus,
    },
    ToggleServersButton {
        restart: bool,
    },
    Header {
        header: Option<SharedString>,
        separator: bool,
    },
}

impl LspMenuItem {
    fn server_info(&self) -> Option<ServerInfo> {
        match self {
            Self::Header { .. } | Self::ToggleServersButton { .. } => None,
            Self::WithHealthCheck { server_id, health, binary_status, .. } => Some(ServerInfo {
                name: health.name.clone(),
                id: *server_id,
                health: health.health(),
                binary_status: binary_status.clone(),
                message: health.message(),
            }),
            Self::WithBinaryStatus { server_id, server_name, binary_status, .. } => Some(ServerInfo {
                name: server_name.clone(),
                id: *server_id,
                health: None,
                binary_status: Some(binary_status.clone()),
                message: binary_status.message.clone(),
            }),
        }
    }
}

impl ServerData<'_> {
    fn into_lsp_item(self) -> LspMenuItem {
        match self {
            Self::WithHealthCheck { server_id, health, binary_status, .. } => LspMenuItem::WithHealthCheck {
                server_id,
                health: health.clone(),
                binary_status: binary_status.cloned(),
            },
            Self::WithBinaryStatus { server_id, server_name, binary_status, .. } => LspMenuItem::WithBinaryStatus {
                server_id,
                server_name: server_name.clone(),
                binary_status: binary_status.clone(),
            },
        }
    }
}

/// Toggles the menu of the workspace's language server button.
pub(crate) fn init(workspace_actions: &mut WorkspaceActions) {
    workspace_actions.register_action(|workspace, _: &ToggleMenu, window, cx| {
        if let Some(button) = workspace.status_bar().read(cx).item_of_type::<LspButton>() {
            let menu = button.read(cx).popover_menu_handle.clone();
            menu.toggle(window, cx);
        }
    });
}

impl LspButton {
    pub fn new(workspace: &Workspace, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let popover_menu_handle = PopoverMenuHandle::default();
        let lsp_store = workspace.project().read(cx).lsp_store();
        let mut language_servers = LanguageServers::default();
        for (_, status) in lsp_store.read(cx).language_server_statuses() {
            language_servers
                .binary_statuses
                .insert(status.name.clone(), LanguageServerBinaryStatus { status: BinaryStatus::None, message: None });
        }

        cx.subscribe_in(&lsp_store, window, |lsp_button, _, e, window, cx| {
            lsp_button.on_lsp_store_event(e, window, cx);
        })
        .detach();

        let server_state = cx.new(|_| LanguageServerState {
            workspace: workspace.weak_handle(),
            items: Vec::new(),
            lsp_store: lsp_store.downgrade(),
            active_editor: None,
            language_servers,
            process_memory_cache: Rc::new(RefCell::new(ProcessMemoryCache::new())),
        });

        let mut lsp_button =
            Self { server_state, popover_menu_handle, lsp_menu: None, lsp_menu_refresh: Task::ready(()) };
        if !lsp_button.server_state.read(cx).language_servers.binary_statuses.is_empty() {
            lsp_button.refresh_lsp_menu(true, window, cx);
        }

        lsp_button
    }

    fn on_lsp_store_event(&mut self, e: &LspStoreEvent, window: &Window, cx: &mut Context<Self>) {
        let mut updated = false;

        // TODO `LspStore` is global and reports status from all language servers, even from the other windows.
        match e {
            LspStoreEvent::LanguageServerStatus { language_server_id, name, status } => match status {
                LanguageServerStatusUpdate::Binary(binary_status) => {
                    let Some(name) = name.as_ref() else {
                        return;
                    };
                    let message = match binary_status {
                        BinaryStatus::NotInstalled { message } => Some(message.as_str()),
                        BinaryStatus::Failed { error } => Some(error.as_str()),
                        // lint: expect(wildcard_match) only some variants matter here
                        _ => None,
                    };
                    self.server_state.update(cx, |state, _| {
                        state.language_servers.update_binary_status(binary_status.clone(), message, name.clone());
                    });
                    updated = true;
                }
                LanguageServerStatusUpdate::Health(health, message) => {
                    self.server_state.update(cx, |state, _| {
                        state.language_servers.update_server_health(
                            *language_server_id,
                            *health,
                            message.as_deref(),
                            name.clone(),
                        );
                    });
                    updated = true;
                }
            },
            LspStoreEvent::LanguageServerRegisteredForBuffer { language_server_id, name, buffer_abs_path, .. } => {
                self.server_state.update(cx, |state, cx| {
                    let Ok(worktree) = state.workspace.update(cx, |workspace, cx| {
                        workspace
                            .project()
                            .read(cx)
                            .find_worktree(buffer_abs_path, cx)
                            .map(|(worktree, _)| worktree.downgrade())
                    }) else {
                        return;
                    };
                    state.language_servers.register_for_buffer(
                        buffer_abs_path.clone(),
                        worktree,
                        *language_server_id,
                        name.clone(),
                    );
                });
                updated = true;
            }
            LspStoreEvent::LanguageServerRemoved(server_id) => {
                self.server_state.update(cx, |state, _| {
                    state.language_servers.remove_server(*server_id);
                });
                updated = true;
            }
            // lint: expect(wildcard_match) only some variants matter here
            _ => {}
        }

        if updated {
            self.refresh_lsp_menu(false, window, cx);
        }
    }

    fn regenerate_items(&self, cx: &mut App) {
        self.server_state.update(cx, |state, cx| {
            let active_worktrees = state
                .active_editor
                .as_ref()
                .into_iter()
                .flat_map(|active_editor| {
                    active_editor.editor.upgrade().into_iter().flat_map(|active_editor| {
                        active_editor
                            .read(cx)
                            .buffer()
                            .read(cx)
                            .all_buffers()
                            .into_iter()
                            .filter_map(|buffer| worktree::File::from_dyn(buffer.read(cx).file()))
                            .map(|buffer_file| buffer_file.worktree.clone())
                    })
                })
                .collect::<FxHashSet<_>>();

            let mut server_ids_to_worktrees = HashMap::<LanguageServerId, Entity<Worktree>>::default();
            let mut server_names_to_worktrees =
                HashMap::<LanguageServerName, FxHashSet<(Entity<Worktree>, LanguageServerId)>>::default();
            for servers_for_path in state.language_servers.servers_per_buffer_abs_path.values() {
                if let Some(worktree) = servers_for_path.worktree.as_ref().and_then(WeakEntity::upgrade) {
                    for (server_id, server_name) in &servers_for_path.servers {
                        server_ids_to_worktrees.insert(*server_id, worktree.clone());
                        if let Some(server_name) = server_name {
                            server_names_to_worktrees
                                .entry(server_name.clone())
                                .or_default()
                                .insert((worktree.clone(), *server_id));
                        }
                    }
                }
            }
            state
                .lsp_store
                .update(cx, |lsp_store, cx| {
                    for (server_id, status) in lsp_store.language_server_statuses() {
                        if let Some(worktree) = status.worktree.and_then(|worktree_id| {
                            lsp_store.worktree_store().read(cx).worktree_for_id(worktree_id, cx)
                        }) {
                            server_ids_to_worktrees.insert(server_id, worktree.clone());
                            server_names_to_worktrees
                                .entry(status.name.clone())
                                .or_default()
                                .insert((worktree, server_id));
                        }
                    }
                })
                .ok();

            let mut servers_per_worktree = BTreeMap::<SharedString, Vec<ServerData>>::new();
            let mut servers_with_health_checks = FxHashSet::default();

            for (server_id, health) in &state.language_servers.health_statuses {
                let worktree = server_ids_to_worktrees.get(server_id).or_else(|| {
                    let worktrees = server_names_to_worktrees.get(&health.name)?;
                    worktrees
                        .iter()
                        .find(|(worktree, _)| active_worktrees.contains(worktree))
                        .or_else(|| worktrees.iter().next())
                        .map(|(worktree, _)| worktree)
                });
                servers_with_health_checks.insert(&health.name);
                let worktree_name = worktree.map(|worktree| SharedString::new(worktree.read(cx).root_name_str()));

                let binary_status = state.language_servers.binary_statuses.get(&health.name);
                let server_data = ServerData::WithHealthCheck { server_id: *server_id, health, binary_status };
                if let Some(worktree_name) = worktree_name {
                    servers_per_worktree.entry(worktree_name).or_default().push(server_data);
                }
            }

            let mut can_stop_all = !state.language_servers.health_statuses.is_empty();
            let mut can_restart_all = state.language_servers.health_statuses.is_empty();
            for (server_name, binary_status) in state
                .language_servers
                .binary_statuses
                .iter()
                .filter(|(name, _)| !servers_with_health_checks.contains(name))
            {
                match binary_status.status {
                    BinaryStatus::None => {
                        can_restart_all = false;
                        can_stop_all |= true;
                    }
                    BinaryStatus::Starting | BinaryStatus::Stopping => {
                        can_restart_all = false;
                        can_stop_all = false;
                    }
                    BinaryStatus::Stopped | BinaryStatus::NotInstalled { .. } | BinaryStatus::Failed { .. } => {}
                }

                if let Some(worktrees_for_name) = server_names_to_worktrees.get(server_name)
                    && let Some((worktree, server_id)) = worktrees_for_name
                        .iter()
                        .find(|(worktree, _)| active_worktrees.contains(worktree))
                        .or_else(|| worktrees_for_name.iter().next())
                {
                    let worktree_name = SharedString::new(worktree.read(cx).root_name_str());
                    servers_per_worktree.entry(worktree_name).or_default().push(ServerData::WithBinaryStatus {
                        server_name,
                        binary_status,
                        server_id: *server_id,
                    });
                } else if let Some((worktree, server_id)) =
                    state.language_servers.removed_server_worktrees.get(server_name)
                    && let Some(worktree) = worktree.upgrade()
                {
                    let worktree_name = SharedString::new(worktree.read(cx).root_name_str());
                    servers_per_worktree.entry(worktree_name).or_default().push(ServerData::WithBinaryStatus {
                        server_name,
                        binary_status,
                        server_id: *server_id,
                    });
                }
            }

            let mut new_lsp_items = Vec::with_capacity(servers_per_worktree.len() + 1);
            for (worktree_name, worktree_servers) in servers_per_worktree {
                if worktree_servers.is_empty() {
                    continue;
                }
                new_lsp_items.push(LspMenuItem::Header { header: Some(worktree_name), separator: false });
                new_lsp_items.extend(worktree_servers.into_iter().map(ServerData::into_lsp_item));
            }
            if !new_lsp_items.is_empty() {
                if can_stop_all {
                    new_lsp_items.push(LspMenuItem::ToggleServersButton { restart: true });
                    new_lsp_items.push(LspMenuItem::ToggleServersButton { restart: false });
                } else if can_restart_all {
                    new_lsp_items.push(LspMenuItem::ToggleServersButton { restart: true });
                }
            }

            state.items = new_lsp_items;
        });
    }

    fn refresh_lsp_menu(&mut self, create_if_empty: bool, window: &Window, cx: &Context<Self>) {
        if create_if_empty || self.lsp_menu.is_some() {
            let state = self.server_state.clone();
            self.lsp_menu_refresh = cx.spawn_in(window, async move |lsp_button, cx| {
                cx.background_executor().timer(Duration::from_millis(30)).await;
                lsp_button
                    .update_in(cx, |lsp_button, window, cx| {
                        lsp_button.regenerate_items(cx);
                        let menu = ContextMenu::build(window, cx, |menu, _, cx| {
                            state.update(cx, |state, cx| state.fill_menu(menu, cx))
                        });
                        lsp_button.lsp_menu = Some(menu.clone());
                        lsp_button.popover_menu_handle.refresh_menu(
                            window,
                            cx,
                            Rc::new(move |_, _| Some(menu.clone())),
                        );
                        cx.notify();
                    })
                    .ok();
            });
        }
    }
}

impl StatusItemView for LspButton {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn workspace::ItemHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = active_pane_item.and_then(<dyn workspace::ItemHandle + 'static>::downcast::<Editor>) {
            if Some(&editor)
                != self
                    .server_state
                    .read(cx)
                    .active_editor
                    .as_ref()
                    .and_then(|active_editor| active_editor.editor.upgrade())
                    .as_ref()
            {
                let editor_buffers = FxHashSet::from_iter(
                    editor
                        .read(cx)
                        .buffer()
                        .read(cx)
                        .snapshot(cx)
                        .excerpts()
                        .map(|excerpt| excerpt.context.start.buffer_id),
                );
                let editor_subscription =
                    cx.subscribe_in(&editor, window, |lsp_button, _, e: &EditorEvent, window, cx| match e {
                        EditorEvent::BufferRangesUpdated { buffer, .. } => {
                            let updated = lsp_button.server_state.update(cx, |state, cx| {
                                if let Some(active_editor) = state.active_editor.as_mut() {
                                    let buffer_id = buffer.read(cx).buffer_id();
                                    active_editor.editor_buffers.insert(buffer_id)
                                } else {
                                    false
                                }
                            });
                            if updated {
                                lsp_button.refresh_lsp_menu(false, window, cx);
                            }
                        }
                        EditorEvent::BuffersRemoved { removed_buffer_ids } => {
                            let removed = lsp_button.server_state.update(cx, |state, _| {
                                let Some(active_editor) = state.active_editor.as_mut() else {
                                    return false;
                                };
                                let mut removed = false;
                                for id in removed_buffer_ids {
                                    active_editor.editor_buffers.retain(|buffer_id| {
                                        let retain = buffer_id != id;
                                        removed |= !retain;
                                        retain
                                    });
                                }
                                removed
                            });
                            if removed {
                                lsp_button.refresh_lsp_menu(false, window, cx);
                            }
                        }
                        // lint: expect(wildcard_match) only some variants matter here
                        _ => {}
                    });
                self.server_state.update(cx, |state, _| {
                    state.active_editor = Some(ActiveEditor {
                        editor: editor.downgrade(),
                        _editor_subscription: editor_subscription,
                        editor_buffers,
                    });
                });
                self.refresh_lsp_menu(true, window, cx);
            }
        } else if self.server_state.read(cx).active_editor.is_some() {
            self.server_state.update(cx, |state, _| {
                state.active_editor = None;
            });
            self.refresh_lsp_menu(false, window, cx);
        }
    }
}

impl Render for LspButton {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        if self.server_state.read(cx).language_servers.is_empty() || self.lsp_menu.is_none() {
            return div().hidden();
        }

        let state = self.server_state.read(cx);
        let mut has_errors = false;
        let mut has_warnings = false;
        let mut has_other_notifications = false;
        for binary_status in state.language_servers.binary_statuses.values() {
            has_errors |= matches!(binary_status.status, BinaryStatus::Failed { .. });
            has_other_notifications |=
                binary_status.message.is_some() && !matches!(binary_status.status, BinaryStatus::NotInstalled { .. });
        }

        for server in state.language_servers.health_statuses.values() {
            if let Some((message, health)) = &server.health {
                has_other_notifications |= message.is_some();
                match health {
                    ServerHealth::Ok => {}
                    ServerHealth::Warning => has_warnings = true,
                    ServerHealth::Error => has_errors = true,
                }
            }
        }

        let (indicator, description) = if has_errors {
            (Some(Indicator::dot().color(Color::Error)), "Server with errors")
        } else if has_warnings {
            (Some(Indicator::dot().color(Color::Warning)), "Server with warnings")
        } else if has_other_notifications {
            (Some(Indicator::dot().color(Color::Modified)), "Server with notifications")
        } else {
            (None, "All Servers Operational")
        };

        let lsp_button = cx.weak_entity();

        div().child(
            PopoverMenu::new("lsp-tool")
                .on_open(Rc::new(move |_window, _cx| {}))
                .menu(move |_, cx| lsp_button.read_with(cx, |lsp_button, _| lsp_button.lsp_menu.clone()).ok().flatten())
                .anchor(Anchor::BottomLeft)
                .with_handle(self.popover_menu_handle.clone())
                .trigger_with_tooltip(
                    IconButton::new("ed-lsp-tool-button", icons::BOLT_OUTLINED)
                        .when_some(indicator, IconButton::indicator)
                        .icon_size(IconSize::Small)
                        .tab_index(0_isize)
                        .indicator_border_color(Some(theme::theme().colors().status_bar_background)),
                    move |_window, cx| Tooltip::with_meta("Language Servers", Some(&ToggleMenu), description, cx),
                ),
        )
    }
}

#[cfg(test)]
mod tests {

    use super::BinaryStatus;
    use super::Color;
    use super::HashMap;
    use super::LanguageServerId;
    use super::LanguageServerName;
    use super::LanguageServers;
    use super::PathBuf;
    use super::ServerHealth;
    use super::ServersForPath;
    use super::WeakEntity;
    use super::binary_status_label;

    #[test]
    fn not_installed_server_is_greyed_out_not_an_error() {
        let name = LanguageServerName::new_static("terraform-ls");
        let status = BinaryStatus::NotInstalled { message: "not found".into() };
        assert_eq!(binary_status_label(&status), Some((Color::Disabled, "Not Installed")));

        let mut language_servers = LanguageServers::default();
        language_servers.update_server_health(LanguageServerId(1), ServerHealth::Ok, None, Some(name.clone()));
        language_servers.update_binary_status(status.clone(), Some("not found"), name.clone());

        assert!(language_servers.health_statuses.is_empty());
        let binary_status = &language_servers.binary_statuses[&name];
        assert_eq!(binary_status.status, status);
        assert_eq!(binary_status.message.as_deref(), Some("not found"));
    }

    #[test]
    fn registered_server_is_tied_to_the_buffer_worktree() {
        let name = LanguageServerName::new_static("terraform-ls");
        let path = PathBuf::from("/proj/main.tf");
        let mut language_servers = LanguageServers::default();

        language_servers.register_for_buffer(
            path.clone(),
            Some(WeakEntity::new_invalid()),
            LanguageServerId(1),
            Some(name.clone()),
        );
        // A later registration without a worktree keeps the known one.
        language_servers.register_for_buffer(path.clone(), None, LanguageServerId(2), None);

        let servers_for_path = &language_servers.servers_per_buffer_abs_path[&path];
        assert!(servers_for_path.worktree.is_some());
        assert_eq!(servers_for_path.servers[&LanguageServerId(1)], Some(name));
        assert_eq!(servers_for_path.servers[&LanguageServerId(2)], None);
    }

    #[test]
    fn removed_server_keeps_its_worktree() {
        let name = LanguageServerName::new_static("rust-analyzer");
        let mut language_servers = LanguageServers::default();
        language_servers.servers_per_buffer_abs_path.insert(
            PathBuf::from("/proj/src/main.rs"),
            ServersForPath {
                servers: HashMap::from_iter([(LanguageServerId(1), Some(name.clone()))]),
                worktree: Some(WeakEntity::new_invalid()),
            },
        );

        language_servers.remove_server(LanguageServerId(1));

        assert!(language_servers.servers_per_buffer_abs_path.is_empty());
        let (_, server_id) =
            language_servers.removed_server_worktrees.get(&name).expect("removed server should keep its worktree");
        assert_eq!(*server_id, LanguageServerId(1));
    }

    #[test]
    fn removed_server_without_worktree_is_not_recorded() {
        let mut language_servers = LanguageServers::default();
        language_servers.servers_per_buffer_abs_path.insert(
            PathBuf::from("/scratch.rs"),
            ServersForPath {
                servers: HashMap::from_iter([(
                    LanguageServerId(1),
                    Some(LanguageServerName::new_static("rust-analyzer")),
                )]),
                worktree: None,
            },
        );

        language_servers.remove_server(LanguageServerId(1));

        assert!(language_servers.removed_server_worktrees.is_empty());
    }
}
