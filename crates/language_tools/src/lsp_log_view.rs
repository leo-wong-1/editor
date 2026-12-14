use std::any::TypeId;
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::sync::Arc;

use actions::editor::MoveToEnd;
use editor::Editor;
use editor::EditorEvent;
use editor::scroll::Autoscroll;
use gpui::Anchor;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::SharedString;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::WeakEntity;
use gpui::Window;
use gpui::div;
use language::LanguageRegistry;
use lsp::LanguageServer;
use lsp::LanguageServerId;
use lsp::LanguageServerName;
use lsp::LanguageServerSelector;
use lsp_types::MessageType;
use lsp_types::SetTraceParams;
use lsp_types::TraceValue;
use lsp_types::notification::SetTrace;
use multi_buffer::MultiBuffer;
use multi_buffer::MultiBufferOffset;
use project::LanguageServerStatus;
use project::Project;
use project::lsp_store::log_store;
use project::lsp_store::log_store::Event;
use project::lsp_store::log_store::LanguageServerLogKey;
use project::lsp_store::log_store::LogKind;
use project::lsp_store::log_store::LogStore;
use project::lsp_store::log_store::Message;
use project::search::SearchQuery;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use ui::Button;
use ui::Checkbox;
use ui::Clickable as _;
use ui::Color;
use ui::ContextMenu;
use ui::Icon;
use ui::IconSize;
use ui::Label;
use ui::PopoverMenu;
use ui::ToggleState;
use ui::h_flex;
use workspace::ToolbarItemEvent;
use workspace::ToolbarItemLocation;
use workspace::ToolbarItemView;
use workspace::Workspace;
use workspace::item::Item;
use workspace::item::ItemEvent;
use workspace::item::ItemHandle;
use workspace::searchable::Direction;
use workspace::searchable::SearchEvent;
use workspace::searchable::SearchOptions;
use workspace::searchable::SearchToken;
use workspace::searchable::SearchableItem;
use workspace::searchable::SearchableItemHandle;
use workspace::searchable::SeedQuery;

pub(crate) fn open(
    log_store: &Entity<LogStore>,
    workspace: WeakEntity<Workspace>,
    server: LanguageServerSelector,
    window: &Window,
    cx: &mut App,
) {
    log_store.update(cx, |_, cx| {
        cx.spawn_in(window, async move |log_store, cx| {
            let Some(log_store) = log_store.upgrade() else {
                return;
            };
            workspace
                .update_in(cx, |workspace, window, cx| {
                    let project = workspace.project().clone();
                    let weak_project = project.downgrade();
                    let log_view = if let Some(log_view) = workspace.item_of_type::<LspLogView>(cx) {
                        workspace.activate_item(&log_view, true, true, window, cx);
                        log_view
                    } else {
                        let log_view = cx.new(|cx| LspLogView::new(project, log_store.clone(), window, cx));
                        workspace.add_item_to_active_pane(Box::new(log_view.clone()), None, true, window, cx);
                        log_view
                    };
                    log_view.update(cx, |log_view, cx| {
                        let server_key = match server {
                            LanguageServerSelector::Id(id) => log_store
                                .read(cx)
                                .language_servers
                                .keys()
                                .find(|key| key.server_id == id && key.is_for_project(&weak_project))
                                .cloned(),
                            LanguageServerSelector::Name(name) => log_store
                                .read(cx)
                                .language_servers
                                .iter()
                                .find(|(key, state)| {
                                    key.is_for_project(&weak_project) && state.name.as_ref() == Some(&name)
                                })
                                .map(|(key, _)| key.clone()),
                        };
                        if let Some(server_key) = server_key {
                            log_view.show_logs_for_server(&server_key, window, cx);
                        }
                    });
                })
                .ok();
        })
        .detach();
    });
}

struct LspLogView {
    editor: Entity<Editor>,
    editor_subscriptions: Vec<Subscription>,
    log_store: Entity<LogStore>,
    current_server_key: Option<LanguageServerLogKey>,
    active_entry_kind: LogKind,
    enabled_streams: FxHashMap<LanguageServerLogKey, EnabledLogStreams>,
    project: Entity<Project>,
    focus_handle: FocusHandle,
}

struct EnabledLogStreams {
    generation: usize,
    log_kinds: FxHashSet<LogKind>,
}

pub struct LspLogToolbarItemView {
    log_view: Option<Entity<LspLogView>>,
    log_view_subscription: Option<Subscription>,
}

#[derive(Clone, Debug, PartialEq)]
struct LogMenuItem {
    server_id: LanguageServerId,
    server_name: LanguageServerName,
    worktree_root_name: String,
    rpc_trace_enabled: bool,
    selected_entry: LogKind,
    trace_level: TraceValue,
    project: WeakEntity<Project>,
}

impl LogMenuItem {
    fn key(&self) -> LanguageServerLogKey {
        LanguageServerLogKey::new(self.project.clone(), self.server_id)
    }
}

pub(crate) fn init(cx: &mut App) {
    let log_store = log_store::init(cx);

    cx.observe_new(move |workspace: &mut Workspace, _, cx| {
        log_store.update(cx, |store, cx| {
            store.add_project(workspace.project(), cx);
        });
    })
    .detach();
}

impl LspLogView {
    fn new(project: Entity<Project>, log_store: Entity<LogStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let weak_project = project.downgrade();
        let server_key = log_store.read(cx).server_keys_for_project(&weak_project).next();
        cx.observe_in(&log_store, window, move |this, store, window, cx| {
            this.prune_enabled_streams(cx);
            let server_key = this
                .current_server_key
                .as_ref()
                .filter(|key| store.read(cx).language_servers.contains_key(key) && key.is_for_project(&weak_project))
                .cloned()
                .or_else(|| store.read(cx).server_keys_for_project(&weak_project).next());
            if let Some(server_key) = server_key {
                let stream_is_enabled = this.active_entry_kind == LogKind::ServerInfo
                    || this
                        .enabled_streams
                        .get(&server_key)
                        .is_some_and(|streams| streams.log_kinds.contains(&this.active_entry_kind));
                if this.current_server_key.as_ref() == Some(&server_key) {
                    if !stream_is_enabled {
                        // Rebuilding from the store would duplicate logs whose events are still queued.
                        this.set_stream_enabled(&server_key, this.active_entry_kind, true, cx);
                    }
                } else {
                    match this.active_entry_kind {
                        LogKind::Rpc => this.show_rpc_trace_for_server(server_key, window, cx),
                        LogKind::Trace => this.show_trace_for_server(&server_key, window, cx),
                        LogKind::Logs => this.show_logs_for_server(&server_key, window, cx),
                        LogKind::ServerInfo => this.show_server_info(server_key, window, cx),
                    }
                }
            }

            cx.notify();
        })
        .detach();

        cx.subscribe_in(&log_store, window, move |log_view, _, e, window, cx| match e {
            Event::NewServerLogEntry { key, kind, text } => {
                if log_view.current_server_key.as_ref() == Some(key) && *kind == log_view.active_entry_kind {
                    log_view.editor.update(cx, |editor, cx| {
                        editor.set_read_only(false);
                        let last_offset = editor.buffer().read(cx).len(cx);
                        let newest_cursor_is_at_end =
                            editor.selections.newest::<MultiBufferOffset>(&editor.display_snapshot(cx)).start
                                >= last_offset;
                        editor.edit(
                            vec![(last_offset..last_offset, text.as_str()), (last_offset..last_offset, "\n")],
                            cx,
                        );
                        if text.len() > 1024 {
                            let b = editor
                                .buffer()
                                .read(cx)
                                .as_singleton()
                                .expect("log editor has a singleton buffer")
                                .read(cx);
                            let fold_offset = b.as_rope().ceil_char_boundary(last_offset.0 + 1024);
                            editor.fold_ranges(
                                vec![MultiBufferOffset(fold_offset)..MultiBufferOffset(b.as_rope().len())],
                                false,
                                window,
                                cx,
                            );
                        }

                        if newest_cursor_is_at_end {
                            editor.request_autoscroll(Autoscroll::bottom(), cx);
                        }
                        editor.set_read_only(true);
                    });
                }
            }
        })
        .detach();
        let (editor, editor_subscriptions) = Self::editor_for_logs(String::new(), window, cx);

        let focus_handle = cx.focus_handle();
        cx.on_focus(&focus_handle, window, |log_view, window, cx| {
            window.focus(&log_view.editor.focus_handle(cx), cx);
        })
        .detach();

        cx.on_release(|log_view, cx| {
            let enabled_streams = log_view
                .enabled_streams
                .iter()
                .flat_map(|(key, streams)| {
                    streams.log_kinds.iter().map(|log_kind| (key.clone(), *log_kind)).collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            for (key, log_kind) in enabled_streams {
                log_view.set_stream_enabled(&key, log_kind, false, cx);
            }
        })
        .detach();

        let mut lsp_log_view = Self {
            focus_handle,
            editor,
            editor_subscriptions,
            project,
            log_store,
            current_server_key: None,
            active_entry_kind: LogKind::Logs,
            enabled_streams: FxHashMap::default(),
        };
        if let Some(server_key) = server_key {
            lsp_log_view.show_logs_for_server(&server_key, window, cx);
        }
        lsp_log_view
    }

    fn editor_for_logs(
        log_contents: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<Editor>, Vec<Subscription>) {
        let editor = initialize_new_editor(log_contents, true, window, cx);
        set_language(&editor, "Log", cx);
        let editor_subscription =
            cx.subscribe(&editor, |_, _, event: &EditorEvent, cx: &mut Context<LspLogView>| cx.emit(event.clone()));
        let search_subscription =
            cx.subscribe(&editor, |_, _, event: &SearchEvent, cx: &mut Context<LspLogView>| cx.emit(event.clone()));
        (editor, vec![editor_subscription, search_subscription])
    }

    fn editor_for_server_info(
        info: ServerInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<Editor>, Vec<Subscription>) {
        let server_info = format!(
            "* Server: {NAME} (id {ID})

* Version: {VERSION}

* Binary: {BINARY}

* Registered workspace folders:
{WORKSPACE_FOLDERS}

* Capabilities: {CAPABILITIES}

* Configuration: {CONFIGURATION}",
            NAME = info.status.name,
            ID = info.id,
            VERSION = info.status.server_version.as_ref().map_or("Unknown", AsRef::as_ref),
            BINARY = info.status.binary.as_ref().map_or_else(|| "Unknown".to_owned(), |binary| format!("{binary:#?}")),
            WORKSPACE_FOLDERS = info
                .status
                .workspace_folders
                .iter()
                .filter_map(|uri| uri.to_file_path().ok())
                .map(|path| path.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(", "),
            CAPABILITIES = serde_json::to_string_pretty(&info.capabilities)
                .unwrap_or_else(|e| format!("Failed to serialize capabilities: {e}")),
            CONFIGURATION = info
                .status
                .configuration
                .map(|configuration| serde_json::to_string_pretty(&configuration))
                .transpose()
                .unwrap_or_else(|e| Some(format!("Failed to serialize configuration: {e}")))
                .unwrap_or_else(|| "Unknown".to_owned()),
        );
        let editor = initialize_new_editor(server_info, false, window, cx);
        let editor_subscription =
            cx.subscribe(&editor, |_, _, event: &EditorEvent, cx: &mut Context<LspLogView>| cx.emit(event.clone()));
        let search_subscription =
            cx.subscribe(&editor, |_, _, event: &SearchEvent, cx: &mut Context<LspLogView>| cx.emit(event.clone()));
        (editor, vec![editor_subscription, search_subscription])
    }

    fn menu_items(&self, cx: &App) -> Vec<LogMenuItem> {
        let log_store = self.log_store.read(cx);

        let unknown_server = LanguageServerName::new_static("unknown server");
        let project = self.project.downgrade();

        let mut rows = log_store
            .language_servers
            .iter()
            .filter(|(key, _)| key.is_for_project(&project))
            .map(|(key, state)| {
                let worktree_root_name =
                    state.worktree_id.and_then(|id| self.project.read(cx).worktree_for_id(id, cx)).map_or_else(
                        || "Unknown worktree".to_owned(),
                        |worktree| worktree.read(cx).root_name_str().to_owned(),
                    );

                LogMenuItem {
                    server_id: key.server_id,
                    server_name: state.name.clone().unwrap_or_else(|| unknown_server.clone()),
                    project: key.project.clone(),
                    worktree_root_name,
                    rpc_trace_enabled: self.enabled_streams.get(key).is_some_and(|streams| {
                        streams.generation == state.generation && streams.log_kinds.contains(&LogKind::Rpc)
                    }),
                    selected_entry: self.active_entry_kind,
                    trace_level: TraceValue::Off,
                }
            })
            .collect::<Vec<_>>();
        rows.sort_by_key(|row| row.server_id);
        rows
    }

    fn prune_enabled_streams(&mut self, cx: &App) {
        let log_store = self.log_store.read(cx);
        self.enabled_streams.retain(|key, streams| {
            log_store.language_servers.get(key).is_some_and(|state| state.generation == streams.generation)
        });
    }

    fn set_stream_enabled(&mut self, key: &LanguageServerLogKey, log_kind: LogKind, enabled: bool, cx: &mut App) {
        // A view can be released before the observer sees a removed or replaced registration.
        self.prune_enabled_streams(cx);
        if enabled {
            let already_enabled =
                self.enabled_streams.get(key).is_some_and(|streams| streams.log_kinds.contains(&log_kind));
            if already_enabled {
                return;
            }
            let Some(generation) = self.log_store.update(cx, |log_store, _| {
                log_store.retain_view_log_stream(key, log_kind)?;
                Some(log_store.get_language_server_state(key)?.generation)
            }) else {
                return;
            };
            self.enabled_streams
                .entry(key.clone())
                .or_insert_with(|| EnabledLogStreams { generation, log_kinds: FxHashSet::default() })
                .log_kinds
                .insert(log_kind);
        } else {
            let Some(streams) = self.enabled_streams.get_mut(key) else {
                return;
            };
            if !streams.log_kinds.remove(&log_kind) {
                return;
            }
            if streams.log_kinds.is_empty() {
                self.enabled_streams.remove(key);
            }
            self.log_store.update(cx, |log_store, _| {
                log_store.release_view_log_stream(key, log_kind);
            });
        }
    }

    fn set_visible_log_stream(&mut self, key: &LanguageServerLogKey, log_kind: LogKind, cx: &mut App) {
        self.set_stream_enabled(key, log_kind, true, cx);
        let stream_is_enabled =
            self.enabled_streams.get(key).is_some_and(|streams| streams.log_kinds.contains(&log_kind));
        if stream_is_enabled {
            self.disable_visible_log_streams(Some((key, log_kind)), cx);
        }
    }

    fn disable_visible_log_streams(&mut self, except: Option<(&LanguageServerLogKey, LogKind)>, cx: &mut App) {
        let visible_log_streams = self
            .enabled_streams
            .iter()
            .flat_map(|(key, streams)| {
                streams
                    .log_kinds
                    .iter()
                    .filter(|log_kind| matches!(log_kind, LogKind::Logs | LogKind::Trace))
                    .map(|log_kind| (key.clone(), *log_kind))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        for (key, log_kind) in visible_log_streams {
            let should_preserve =
                except.is_some_and(|(except_key, except_kind)| except_key == &key && except_kind == log_kind);
            if !should_preserve {
                self.set_stream_enabled(&key, log_kind, false, cx);
            }
        }
    }

    fn show_logs_for_server(&mut self, key: &LanguageServerLogKey, window: &mut Window, cx: &mut Context<Self>) {
        let typ = self.log_store.read(cx).language_servers.get(key).map_or(MessageType::LOG, |v| v.log_level);
        let log_contents = self.log_store.read(cx).server_logs(key).map(|v| log_contents(v, typ));
        if let Some(log_contents) = log_contents {
            self.current_server_key = Some(key.clone());
            self.active_entry_kind = LogKind::Logs;
            let (editor, editor_subscriptions) = Self::editor_for_logs(log_contents, window, cx);
            self.editor = editor;
            self.editor_subscriptions = editor_subscriptions;
            self.set_visible_log_stream(key, LogKind::Logs, cx);
            cx.notify();
        }
        self.editor.read(cx).focus_handle(cx).focus(window, cx);
    }

    fn update_log_level(
        &self,
        key: &LanguageServerLogKey,
        level: MessageType,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let log_contents = self.log_store.update(cx, |this, _| {
            if let Some(state) = this.get_language_server_state(key) {
                state.log_level = level;
            }

            this.server_logs(key).map(|v| log_contents(v, level))
        });

        if let Some(log_contents) = log_contents {
            self.editor.update(cx, |editor, cx| {
                editor.set_text(log_contents, window, cx);
                editor.move_to_end(&MoveToEnd, window, cx);
            });
            cx.notify();
        }

        self.editor.read(cx).focus_handle(cx).focus(window, cx);
    }

    fn show_trace_for_server(&mut self, key: &LanguageServerLogKey, window: &mut Window, cx: &mut Context<Self>) {
        let trace_level = self
            .log_store
            .update(cx, |log_store, _| Some(log_store.get_language_server_state(key)?.trace_level))
            .unwrap_or(TraceValue::Messages);
        let log_contents = self.log_store.read(cx).server_trace(key).map(|v| log_contents(v, trace_level));
        if let Some(log_contents) = log_contents {
            self.current_server_key = Some(key.clone());
            self.active_entry_kind = LogKind::Trace;
            let (editor, editor_subscriptions) = Self::editor_for_logs(log_contents, window, cx);
            self.editor = editor;
            self.editor_subscriptions = editor_subscriptions;
            self.set_visible_log_stream(key, LogKind::Trace, cx);
            cx.notify();
        }
        self.editor.read(cx).focus_handle(cx).focus(window, cx);
    }

    fn show_rpc_trace_for_server(&mut self, key: LanguageServerLogKey, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_rpc_trace_for_server(&key, true, window, cx);
        let rpc_log = self.log_store.update(cx, |log_store, _| {
            log_store
                .get_language_server_state(&key)?
                .rpc_state
                .as_ref()
                .map(|state| log_contents(&state.rpc_messages, ()))
        });
        if let Some(rpc_log) = rpc_log {
            self.disable_visible_log_streams(None, cx);
            self.current_server_key = Some(key);
            self.active_entry_kind = LogKind::Rpc;
            let (editor, editor_subscriptions) = Self::editor_for_logs(rpc_log, window, cx);
            set_language(&editor, "JSON", cx);

            self.editor = editor;
            self.editor_subscriptions = editor_subscriptions;
            cx.notify();
        }

        self.editor.read(cx).focus_handle(cx).focus(window, cx);
    }

    fn toggle_rpc_trace_for_server(
        &mut self,
        key: &LanguageServerLogKey,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_stream_enabled(key, LogKind::Rpc, enabled, cx);
        if !enabled && self.current_server_key.as_ref() == Some(key) {
            self.show_logs_for_server(key, window, cx);
            cx.notify();
        }
    }

    fn update_trace_level(&self, key: &LanguageServerLogKey, level: TraceValue, cx: &mut Context<Self>) {
        let server = self
            .log_store
            .read(cx)
            .language_servers
            .get(key)
            .and_then(log_store::LanguageServerState::server)
            .or_else(|| self.project.read(cx).lsp_store().read(cx).language_server_for_id(key.server_id));
        if let Some(server) = server {
            self.log_store.update(cx, |this, _| {
                if let Some(state) = this.get_language_server_state(key) {
                    state.trace_level = level;
                }
            });

            server.notify::<SetTrace>(SetTraceParams { value: level }).ok();
        }
    }

    fn show_server_info(&mut self, key: LanguageServerLogKey, window: &mut Window, cx: &mut Context<Self>) {
        let server_id = key.server_id;
        let server_info = self
            .log_store
            .read(cx)
            .language_servers
            .get(&key)
            .and_then(log_store::LanguageServerState::server)
            .as_deref()
            .map(ServerInfo::new);
        let server_info = server_info.or_else(|| {
            self.project.read(cx).lsp_store().update(cx, |lsp_store, _| {
                lsp_store
                    .language_server_for_id(server_id)
                    .as_ref()
                    .map(|language_server| ServerInfo::new(language_server))
                    .or_else(move || {
                        let capabilities = lsp_store.lsp_server_capabilities.get(&server_id)?.clone();
                        let status = lsp_store.language_server_statuses.get(&server_id)?.clone();

                        Some(ServerInfo { id: server_id, capabilities, status })
                    })
            })
        });
        let Some(server_info) = server_info else {
            return;
        };
        self.current_server_key = Some(key);
        self.active_entry_kind = LogKind::ServerInfo;
        let (editor, editor_subscriptions) = Self::editor_for_server_info(server_info, window, cx);
        self.editor = editor;
        self.editor_subscriptions = editor_subscriptions;
        cx.notify();
        self.editor.read(cx).focus_handle(cx).focus(window, cx);
        self.disable_visible_log_streams(None, cx);
    }
}

fn log_contents<T: Message>(lines: &VecDeque<T>, level: <T as Message>::Level) -> String {
    lines.iter().filter(|message| message.should_include(level)).flat_map(|message| [message.as_ref(), "\n"]).collect()
}

impl Render for LspLogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.editor.update(cx, |editor, cx| editor.render(window, cx).into_any_element())
    }
}

impl Focusable for LspLogView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Item for LspLogView {
    type Event = EditorEvent;

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
        Editor::to_item_events(event, f);
    }

    fn tab_content_text(&self, _detail: usize, _cx: &App) -> SharedString {
        "LSP Logs".into()
    }

    fn as_searchable(&self, handle: &Entity<Self>, _: &App) -> Option<Box<dyn SearchableItemHandle>> {
        Some(Box::new(handle.clone()))
    }

    fn act_as_type<'a>(
        &'a self,
        type_id: TypeId,
        self_handle: &'a Entity<Self>,
        _: &'a App,
    ) -> Option<gpui::AnyEntity> {
        if type_id == TypeId::of::<Self>() {
            Some(self_handle.clone().into())
        } else if type_id == TypeId::of::<Editor>() {
            Some(self.editor.clone().into())
        } else {
            None
        }
    }
}

impl SearchableItem for LspLogView {
    type Match = <Editor as SearchableItem>::Match;

    fn clear_matches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, cx| e.clear_matches(window, cx));
    }

    fn update_matches(
        &mut self,
        matches: &[Self::Match],
        active_match_index: Option<usize>,
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |e, cx| e.update_matches(matches, active_match_index, token, window, cx));
    }

    fn query_suggestion(
        &mut self,
        seed_query_override: Option<SeedQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String {
        self.editor.update(cx, |e, cx| e.query_suggestion(seed_query_override, window, cx))
    }

    fn activate_match(
        &mut self,
        index: usize,
        matches: &[Self::Match],
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |e, cx| e.activate_match(index, matches, token, window, cx));
    }

    fn select_matches(
        &mut self,
        matches: &[Self::Match],
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editor.update(cx, |e, cx| e.select_matches(matches, token, window, cx));
    }

    fn find_matches(
        &mut self,
        query: Arc<SearchQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Task<Vec<Self::Match>> {
        self.editor.update(cx, |e, cx| e.find_matches(query, window, cx))
    }

    fn replace(
        &mut self,
        _: &Self::Match,
        _: &SearchQuery,
        _token: SearchToken,
        _window: &mut Window,
        _: &mut Context<Self>,
    ) {
        // Since LSP Log is read-only, it doesn't make sense to support replace operation.
    }
    fn supported_options(&self) -> SearchOptions {
        SearchOptions {
            case: true,
            regex: true,
            find_in_results: false,
            // LSP log is read-only.
            replacement: false,
            select_all: true,
        }
    }
    fn active_match_index(
        &mut self,
        direction: Direction,
        matches: &[Self::Match],
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.editor.update(cx, |e, cx| e.active_match_index(direction, matches, token, window, cx))
    }
}

impl EventEmitter<ToolbarItemEvent> for LspLogToolbarItemView {}

impl ToolbarItemView for LspLogToolbarItemView {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        if let Some(item) = active_pane_item
            && let Some(log_view) = item.downcast::<LspLogView>()
        {
            self.log_view = Some(log_view.clone());
            self.log_view_subscription = Some(cx.observe(&log_view, |_, _, cx| {
                cx.notify();
            }));
            return ToolbarItemLocation::PrimaryLeft;
        }
        self.log_view = None;
        self.log_view_subscription = None;
        ToolbarItemLocation::Hidden
    }
}

impl Render for LspLogToolbarItemView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(log_view) = self.log_view.clone() else {
            return div();
        };

        let (menu_rows, current_server_key) = log_view.update(cx, |log_view, cx| {
            let menu_rows = log_view.menu_items(cx);
            let current_server_key = log_view.current_server_key.clone();
            (menu_rows, current_server_key)
        });

        let current_server = current_server_key
            .and_then(|current_server_key| menu_rows.iter().find(|row| row.key() == current_server_key).cloned());

        let available_language_servers: Vec<_> = menu_rows
            .into_iter()
            .map(|row| (row.key(), row.server_name, row.worktree_root_name, row.selected_entry))
            .collect();

        let log_toolbar_view = cx.weak_entity();

        let lsp_menu = PopoverMenu::new("LspLogView")
            .anchor(Anchor::TopLeft)
            .trigger(
                Button::new(
                    "language_server_menu_header",
                    current_server.as_ref().map_or_else(
                        || "No server selected".into(),
                        |row| Cow::Owned(format!("{} ({})", row.server_name.0, row.worktree_root_name)),
                    ),
                )
                .end_icon(Icon::new(icons::CHEVRON_DOWN).size(IconSize::Small).color(Color::Muted)),
            )
            .menu({
                let log_view = log_view.clone();
                move |window, cx| {
                    let log_view = log_view.clone();
                    ContextMenu::build(window, cx, |mut menu, window, _| {
                        for (server_key, name, worktree_root, active_entry_kind) in &available_language_servers {
                            let label = format!("{name} ({worktree_root})");
                            let server_key = server_key.clone();
                            let active_entry_kind = *active_entry_kind;
                            menu = menu.entry(
                                label,
                                None,
                                window.handler_for(&log_view, move |view, window, cx| {
                                    view.current_server_key = Some(server_key.clone());
                                    view.active_entry_kind = active_entry_kind;
                                    match view.active_entry_kind {
                                        LogKind::Rpc => {
                                            view.toggle_rpc_trace_for_server(&server_key, true, window, cx);
                                            view.show_rpc_trace_for_server(server_key.clone(), window, cx);
                                        }
                                        LogKind::Trace => view.show_trace_for_server(&server_key, window, cx),
                                        LogKind::Logs => view.show_logs_for_server(&server_key, window, cx),
                                        LogKind::ServerInfo => view.show_server_info(server_key.clone(), window, cx),
                                    }
                                    cx.notify();
                                }),
                            );
                        }
                        menu
                    })
                    .into()
                }
            });

        let view_selector = current_server.map(|server| {
            let server_key = server.key();
            let rpc_trace_enabled = server.rpc_trace_enabled;
            let log_view = log_view.clone();
            let label = match server.selected_entry {
                LogKind::Rpc => RPC_MESSAGES,
                LogKind::Trace => SERVER_TRACE,
                LogKind::Logs => SERVER_LOGS,
                LogKind::ServerInfo => SERVER_INFO,
            };
            PopoverMenu::new("LspViewSelector")
                .anchor(Anchor::TopLeft)
                .trigger(
                    Button::new("language_server_menu_header", label)
                        .end_icon(Icon::new(icons::CHEVRON_DOWN).size(IconSize::Small).color(Color::Muted)),
                )
                .menu(move |window, cx| {
                    let log_toolbar_view = log_toolbar_view.upgrade()?;
                    let log_view = log_view.clone();
                    let server_key = server_key.clone();
                    Some(ContextMenu::build(window, cx, move |this, window, _| {
                        this.entry(
                            SERVER_LOGS,
                            None,
                            window.handler_for(&log_view, {
                                let server_key = server_key.clone();
                                move |view, window, cx| {
                                    view.show_logs_for_server(&server_key, window, cx);
                                }
                            }),
                        )
                        .entry(
                            SERVER_TRACE,
                            None,
                            window.handler_for(&log_view, {
                                let server_key = server_key.clone();
                                move |view, window, cx| {
                                    view.show_trace_for_server(&server_key, window, cx);
                                }
                            }),
                        )
                        .custom_entry(
                            {
                                let log_toolbar_view = log_toolbar_view.clone();
                                let server_key = server_key.clone();
                                move |window, _| {
                                    let server_key = server_key.clone();
                                    h_flex()
                                        .w_full()
                                        .justify_between()
                                        .child(Label::new(RPC_MESSAGES))
                                        .child(
                                            div().child(
                                                Checkbox::new(
                                                    "LspLogEnableRpcTrace",
                                                    if rpc_trace_enabled {
                                                        ToggleState::Selected
                                                    } else {
                                                        ToggleState::Unselected
                                                    },
                                                )
                                                .on_click(
                                                    window.listener_for(
                                                        &log_toolbar_view,
                                                        move |view, selection, window, cx| {
                                                            let enabled = matches!(selection, ToggleState::Selected);
                                                            view.toggle_rpc_logging_for_server(
                                                                &server_key,
                                                                enabled,
                                                                window,
                                                                cx,
                                                            );
                                                            cx.stop_propagation();
                                                        },
                                                    ),
                                                ),
                                            ),
                                        )
                                        .into_any_element()
                                }
                            },
                            window.handler_for(&log_view, {
                                let server_key = server_key.clone();
                                move |view, window, cx| {
                                    view.show_rpc_trace_for_server(server_key.clone(), window, cx);
                                }
                            }),
                        )
                        .entry(
                            SERVER_INFO,
                            None,
                            window.handler_for(&log_view, {
                                let server_key = server_key.clone();
                                move |view, window, cx| {
                                    view.show_server_info(server_key.clone(), window, cx);
                                }
                            }),
                        )
                    }))
                })
        });

        h_flex()
            .size_full()
            .gap_1()
            .justify_between()
            .child(h_flex().gap_0p5().child(lsp_menu).children(view_selector).child(log_view.update(
                cx,
                |this, _cx| match this.active_entry_kind {
                    LogKind::Trace => {
                        let log_view = log_view.clone();
                        div().child(
                            PopoverMenu::new("lsp-trace-level-menu")
                                .anchor(Anchor::TopLeft)
                                .trigger(
                                    Button::new("language_server_trace_level_selector", "Trace level").end_icon(
                                        Icon::new(icons::CHEVRON_DOWN).size(IconSize::Small).color(Color::Muted),
                                    ),
                                )
                                .menu({
                                    let log_view = log_view;

                                    move |window, cx| {
                                        let key = log_view.read(cx).current_server_key.clone()?;

                                        let trace_level = log_view.update(cx, |this, cx| {
                                            this.log_store.update(cx, |this, _| {
                                                Some(this.get_language_server_state(&key)?.trace_level)
                                            })
                                        })?;

                                        ContextMenu::build(window, cx, |mut menu, window, cx| {
                                            let log_view = log_view.clone();

                                            for (option, label) in [
                                                (TraceValue::Off, "Off"),
                                                (TraceValue::Messages, "Messages"),
                                                (TraceValue::Verbose, "Verbose"),
                                            ] {
                                                menu = menu.entry(label, None, {
                                                    let log_view = log_view.clone();
                                                    move |_, cx| {
                                                        log_view.update(cx, |this, cx| {
                                                            if let Some(key) = this.current_server_key.clone() {
                                                                this.update_trace_level(&key, option, cx);
                                                            }
                                                        });
                                                    }
                                                });
                                                if option == trace_level {
                                                    menu.select_last(window, cx);
                                                }
                                            }

                                            menu
                                        })
                                        .into()
                                    }
                                }),
                        )
                    }
                    LogKind::Logs => {
                        let log_view = log_view.clone();
                        div().child(
                            PopoverMenu::new("lsp-log-level-menu")
                                .anchor(Anchor::TopLeft)
                                .trigger(
                                    Button::new("language_server_log_level_selector", "Log level").end_icon(
                                        Icon::new(icons::CHEVRON_DOWN).size(IconSize::Small).color(Color::Muted),
                                    ),
                                )
                                .menu({
                                    let log_view = log_view;

                                    move |window, cx| {
                                        let key = log_view.read(cx).current_server_key.clone()?;

                                        let log_level = log_view.update(cx, |this, cx| {
                                            this.log_store.update(cx, |this, _| {
                                                Some(this.get_language_server_state(&key)?.log_level)
                                            })
                                        })?;

                                        ContextMenu::build(window, cx, |mut menu, window, cx| {
                                            let log_view = log_view.clone();

                                            for (option, label) in [
                                                (MessageType::LOG, "Log"),
                                                (MessageType::INFO, "Info"),
                                                (MessageType::WARNING, "Warning"),
                                                (MessageType::ERROR, "Error"),
                                            ] {
                                                menu = menu.entry(label, None, {
                                                    let log_view = log_view.clone();
                                                    move |window, cx| {
                                                        log_view.update(cx, |this, cx| {
                                                            if let Some(key) = this.current_server_key.clone() {
                                                                this.update_log_level(&key, option, window, cx);
                                                            }
                                                        });
                                                    }
                                                });
                                                if option == log_level {
                                                    menu.select_last(window, cx);
                                                }
                                            }

                                            menu
                                        })
                                        .into()
                                    }
                                }),
                        )
                    }
                    LogKind::Rpc | LogKind::ServerInfo => div(),
                },
            )))
            .child(Button::new("clear_log_button", "Clear").on_click(cx.listener(|this, _, window, cx| {
                if let Some(log_view) = this.log_view.as_ref() {
                    log_view.update(cx, |log_view, cx| {
                        log_view.editor.update(cx, |editor, cx| {
                            editor.set_read_only(false);
                            editor.clear(window, cx);
                            editor.set_read_only(true);
                        });
                    });
                }
            })))
    }
}

fn initialize_new_editor(content: String, move_to_end: bool, window: &mut Window, cx: &mut App) -> Entity<Editor> {
    cx.new(|cx| {
        let buffer = cx.new(|cx| language::Buffer::local("", cx));
        let buffer = cx.new(|cx| MultiBuffer::singleton(buffer, cx));
        let mut editor = Editor::full(buffer, None, window, cx);
        editor.set_text(content, window, cx);
        editor.set_show_git_diff_gutter(false, cx);
        editor.set_show_runnables(false, cx);
        editor.set_read_only(true);

        editor.set_soft_wrap_mode(true, cx);
        if move_to_end {
            editor.move_to_end(&MoveToEnd, window, cx);
        }
        editor
    })
}

fn set_language(editor: &Entity<Editor>, name: &str, cx: &mut App) {
    let language = LanguageRegistry::global(cx).language_for_name(name);
    let buffer = editor.read(cx).buffer().read(cx).as_singleton().expect("log buffer should be a singleton");
    buffer.update(cx, |buffer, cx| buffer.set_language(language, cx));
}

const RPC_MESSAGES: &str = "RPC Messages";
const SERVER_LOGS: &str = "Server Logs";
const SERVER_TRACE: &str = "Server Trace";
const SERVER_INFO: &str = "Server Info";

impl LspLogToolbarItemView {
    pub const fn new() -> Self {
        Self { log_view: None, log_view_subscription: None }
    }

    fn toggle_rpc_logging_for_server(
        &self,
        key: &LanguageServerLogKey,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(log_view) = &self.log_view {
            log_view.update(cx, |log_view, cx| {
                log_view.toggle_rpc_trace_for_server(key, enabled, window, cx);
                if !enabled && log_view.current_server_key.as_ref() == Some(key) {
                    log_view.show_logs_for_server(key, window, cx);
                    cx.notify();
                } else if enabled {
                    log_view.show_rpc_trace_for_server(key.clone(), window, cx);
                    cx.notify();
                }
                window.focus(&log_view.focus_handle, cx);
            });
        }
        cx.notify();
    }
}

impl Default for LspLogToolbarItemView {
    fn default() -> Self {
        Self::new()
    }
}

struct ServerInfo {
    id: LanguageServerId,
    capabilities: lsp_types::ServerCapabilities,
    status: LanguageServerStatus,
}

impl ServerInfo {
    fn new(server: &LanguageServer) -> Self {
        Self {
            id: server.server_id(),
            capabilities: server.capabilities(),
            status: LanguageServerStatus {
                name: server.name(),
                language_name: None,
                server_version: server.version(),
                server_readable_version: server.readable_version(),
                pending_work: BTreeMap::default(),
                has_pending_diagnostic_updates: false,
                progress_tokens: FxHashSet::default(),
                worktree: None,
                binary: Some(server.binary().clone()),
                configuration: Some(server.configuration().clone()),
                workspace_folders: server.workspace_folders(),
                process_id: server.process_id(),
            },
        }
    }
}

impl EventEmitter<EditorEvent> for LspLogView {}
impl EventEmitter<SearchEvent> for LspLogView {}
