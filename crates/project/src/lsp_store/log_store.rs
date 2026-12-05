use std::collections::VecDeque;
use std::fmt;
use std::fmt::Debug;
use std::fmt::Formatter;
use std::sync::Arc;
use std::sync::Weak;
use std::time::Duration;
use std::time::Instant;

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::Global;
use gpui::Subscription;
use gpui::TaskExt as _;
use gpui::WeakEntity;
use language::WorktreeId;
use lsp::IoKind;
use lsp::LanguageServer;
use lsp::LanguageServerId;
use lsp::LanguageServerName;
use lsp::LanguageServerSelector;
use lsp::RequestId;
use lsp_types::MessageType;
use lsp_types::TraceValue;
use rustc_hash::FxHashMap;
use serde::Deserialize;

use crate::Project;
use crate::ProjectItem as _;

const MAX_STORED_LOG_ENTRIES: usize = 2000;
const MAX_PENDING_REQUESTS: usize = MAX_STORED_LOG_ENTRIES;

pub fn init(cx: &mut App) -> Entity<LogStore> {
    let log_store = cx.new(LogStore::new);
    cx.set_global(GlobalLogStore(log_store.clone()));
    log_store
}

pub struct GlobalLogStore(pub Entity<LogStore>);

impl Global for GlobalLogStore {}

#[derive(Debug)]
pub enum Event {
    NewServerLogEntry { key: LanguageServerLogKey, kind: LogKind, text: String },
}

impl EventEmitter<Event> for LogStore {}

pub struct LogStore {
    projects: FxHashMap<WeakEntity<Project>, ProjectState>,
    pub language_servers: FxHashMap<LanguageServerLogKey, LanguageServerState>,
    next_server_generation: usize,
    io_tx: mpsc::UnboundedSender<(LanguageServerLogKey, IoKind, String, Instant)>,
}

struct ProjectState {
    _subscriptions: [Subscription; 2],
}

pub trait Message: AsRef<str> {
    type Level: Copy + Debug;
    fn should_include(&self, _: Self::Level) -> bool {
        true
    }
}

#[derive(Debug)]
pub struct LogMessage {
    message: String,
    typ: MessageType,
}

impl AsRef<str> for LogMessage {
    fn as_ref(&self) -> &str {
        &self.message
    }
}

impl Message for LogMessage {
    type Level = MessageType;

    fn should_include(&self, level: Self::Level) -> bool {
        match (self.typ, level) {
            (MessageType::ERROR, _) => true,
            (_, MessageType::ERROR) => false,
            (MessageType::WARNING, _) => true,
            (_, MessageType::WARNING) => false,
            (MessageType::INFO, _) => true,
            (_, MessageType::INFO) => false,
            _ => true,
        }
    }
}

#[derive(Debug)]
pub struct TraceMessage {
    message: String,
    is_verbose: bool,
}

impl AsRef<str> for TraceMessage {
    fn as_ref(&self) -> &str {
        &self.message
    }
}

impl Message for TraceMessage {
    type Level = TraceValue;

    fn should_include(&self, level: Self::Level) -> bool {
        match level {
            TraceValue::Off => false,
            TraceValue::Messages => !self.is_verbose,
            TraceValue::Verbose => true,
        }
    }
}

#[derive(Debug)]
pub struct RpcMessage {
    message: String,
}

impl AsRef<str> for RpcMessage {
    fn as_ref(&self) -> &str {
        &self.message
    }
}

impl Message for RpcMessage {
    type Level = ();
}

pub struct LanguageServerState {
    /// Distinguishes a re-registered key from the registration owned by an older view.
    pub generation: usize,
    pub name: Option<LanguageServerName>,
    pub worktree_id: Option<WorktreeId>,
    server: Option<Weak<LanguageServer>>,
    log_messages: VecDeque<LogMessage>,
    trace_messages: VecDeque<TraceMessage>,
    pub rpc_state: Option<LanguageServerRpcState>,
    pub trace_level: TraceValue,
    pub log_level: MessageType,
    io_logs_subscription: Option<lsp::Subscription>,
    view_log_stream_refcounts: FxHashMap<LogKind, usize>,
}

impl LanguageServerState {
    pub fn server(&self) -> Option<Arc<LanguageServer>> {
        self.server.as_ref()?.upgrade()
    }

    fn has_view_log_stream(&self, log_kind: LogKind) -> bool {
        self.view_log_stream_refcounts.contains_key(&log_kind)
    }

    fn has_log_stream(&self, log_kind: LogKind) -> bool {
        self.has_view_log_stream(log_kind)
    }

    fn synchronize_rpc_state(&mut self) {
        if self.has_log_stream(LogKind::Rpc) {
            self.rpc_state.get_or_insert_with(|| LanguageServerRpcState {
                rpc_messages: VecDeque::with_capacity(MAX_STORED_LOG_ENTRIES),
                header_state: RpcLogHeaderState::default(),
                request_tracker: RpcRequestTracker::default(),
            });
        } else {
            self.rpc_state.take();
        }
    }
}

impl Debug for LanguageServerState {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("LanguageServerState")
            .field("generation", &self.generation)
            .field("name", &self.name)
            .field("worktree_id", &self.worktree_id)
            .field("log_messages", &self.log_messages)
            .field("trace_messages", &self.trace_messages)
            .field("rpc_state", &self.rpc_state)
            .field("trace_level", &self.trace_level)
            .field("log_level", &self.log_level)
            .field("view_log_stream_refcounts", &self.view_log_stream_refcounts)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LanguageServerLogKey {
    pub project: WeakEntity<Project>,
    pub server_id: LanguageServerId,
}

impl LanguageServerLogKey {
    pub const fn new(project: WeakEntity<Project>, server_id: LanguageServerId) -> Self {
        Self { project, server_id }
    }

    pub fn is_for_project(&self, project: &WeakEntity<Project>) -> bool {
        &self.project == project
    }
}

#[derive(Debug)]
pub struct LanguageServerRpcState {
    pub rpc_messages: VecDeque<RpcMessage>,
    header_state: RpcLogHeaderState,
    request_tracker: RpcRequestTracker,
}

#[derive(Debug, Default)]
struct RpcLogHeaderState {
    last_message_kind: Option<MessageKind>,
    last_message_had_elapsed: bool,
}

#[derive(Debug, Default)]
struct RpcRequestTracker {
    pending_requests: FxHashMap<PendingRequestKey, Instant>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PendingRequestKey {
    kind: MessageKind,
    id: RequestId,
}

#[derive(Deserialize)]
struct RpcEnvelope<'a> {
    id: Option<RequestId>,
    method: Option<&'a str>,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
enum MessageKind {
    Send,
    Receive,
}

impl MessageKind {
    const fn opposite(self) -> Self {
        match self {
            Self::Send => Self::Receive,
            Self::Receive => Self::Send,
        }
    }
}

impl RpcLogHeaderState {
    fn header_for_message(&mut self, kind: MessageKind, elapsed: Option<Duration>) -> Option<String> {
        let starts_new_group =
            self.last_message_kind != Some(kind) || self.last_message_had_elapsed || elapsed.is_some();
        self.last_message_kind = Some(kind);
        self.last_message_had_elapsed = elapsed.is_some();

        starts_new_group.then(|| {
            let direction = if kind == MessageKind::Receive { "Receive" } else { "Send" };
            match elapsed {
                Some(elapsed) => format!("\n// {direction} (took {}):", format_duration(elapsed)),
                None => format!("\n// {direction}:"),
            }
        })
    }
}

impl RpcRequestTracker {
    fn observe(&mut self, kind: MessageKind, message: &str, observed_at: Instant) -> Option<Duration> {
        let envelope = serde_json::from_str::<RpcEnvelope>(message).ok()?;
        let id = envelope.id?;
        if envelope.method.is_some() {
            self.insert(PendingRequestKey { kind, id }, observed_at);
            None
        } else {
            let started_at = self.pending_requests.remove(&PendingRequestKey { kind: kind.opposite(), id })?;
            observed_at.checked_duration_since(started_at)
        }
    }

    fn insert(&mut self, key: PendingRequestKey, observed_at: Instant) {
        if self.pending_requests.len() >= MAX_PENDING_REQUESTS
            && !self.pending_requests.contains_key(&key)
            && let Some(oldest_key) =
                self.pending_requests.iter().min_by_key(|(_, started_at)| **started_at).map(|(key, _)| key.clone())
        {
            self.pending_requests.remove(&oldest_key);
        }
        self.pending_requests.insert(key, observed_at);
    }
}

fn format_duration(duration: Duration) -> String {
    let seconds = duration.as_secs_f64();
    if seconds < 0.001 {
        format!("{:.0}µs", seconds * 1_000_000.0)
    } else if seconds < 1.0 {
        format!("{:.1}ms", seconds * 1_000.0)
    } else {
        format!("{seconds:.2}s")
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum LogKind {
    Rpc,
    Trace,
    #[default]
    Logs,
    ServerInfo,
}

impl LogStore {
    fn new(cx: &mut Context<Self>) -> Self {
        let (io_tx, mut io_rx) = mpsc::unbounded();

        let log_store = Self {
            projects: FxHashMap::default(),
            language_servers: FxHashMap::default(),
            next_server_generation: 0,
            io_tx,
        };
        cx.spawn(async move |log_store, cx| {
            while let Some((server_key, io_kind, message, observed_at)) = io_rx.next().await {
                if let Some(log_store) = log_store.upgrade() {
                    log_store.update(cx, |log_store, cx| {
                        log_store.on_io(&server_key, io_kind, &message, observed_at, cx);
                    });
                }
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);

        log_store
    }

    pub fn add_project(&mut self, project: &Entity<Project>, cx: &mut Context<Self>) {
        let weak_project = project.downgrade();
        self.projects.insert(
            project.downgrade(),
            ProjectState {
                _subscriptions: [
                    cx.observe_release(project, move |this, _, _| {
                        this.projects.remove(&weak_project);
                        this.language_servers.retain(|key, _| key.project != weak_project);
                    }),
                    cx.subscribe(project, move |log_store, project, event, cx| {
                        let server_kind = project.downgrade();
                        match event {
                            crate::Event::LanguageServerAdded(id, name, worktree_id) => {
                                log_store.add_language_server(
                                    server_kind,
                                    *id,
                                    Some(name.clone()),
                                    *worktree_id,
                                    project.read(cx).lsp_store().read(cx).language_server_for_id(*id),
                                    cx,
                                );
                            }
                            crate::Event::LanguageServerBufferRegistered { server_id, buffer_id, name, .. } => {
                                let worktree_id = project
                                    .read(cx)
                                    .buffer_for_id(*buffer_id, cx)
                                    .and_then(|buffer| Some(buffer.read(cx).project_path(cx)?.worktree_id));
                                let name = name.clone().or_else(|| {
                                    project
                                        .read(cx)
                                        .lsp_store()
                                        .read(cx)
                                        .language_server_statuses
                                        .get(server_id)
                                        .map(|status| status.name.clone())
                                });
                                log_store.add_language_server(server_kind, *server_id, name, worktree_id, None, cx);
                            }
                            crate::Event::LanguageServerRemoved(id) => {
                                let server_key = LanguageServerLogKey::new(server_kind, *id);
                                log_store.remove_language_server(&server_key, cx);
                            }
                            crate::Event::LanguageServerLog(id, typ, message) => {
                                let server_key = LanguageServerLogKey::new(server_kind.clone(), *id);
                                log_store.add_language_server(server_kind, *id, None, None, None, cx);
                                match typ {
                                    crate::LanguageServerLogType::Log(typ) => {
                                        log_store.add_language_server_log(&server_key, *typ, message, cx);
                                    }
                                    crate::LanguageServerLogType::Trace { verbose_info } => {
                                        log_store.add_language_server_trace(
                                            &server_key,
                                            message,
                                            verbose_info.as_deref(),
                                            cx,
                                        );
                                    }
                                }
                            }
                            // lint: expect(wildcard_match) only some variants matter here
                            _ => {}
                        }
                    }),
                ],
            },
        );
    }

    pub fn get_language_server_state(&mut self, key: &LanguageServerLogKey) -> Option<&mut LanguageServerState> {
        self.language_servers.get_mut(key)
    }

    fn add_language_server(
        &mut self,
        project: WeakEntity<Project>,
        server_id: LanguageServerId,
        name: Option<LanguageServerName>,
        worktree_id: Option<WorktreeId>,
        server: Option<Arc<LanguageServer>>,
        cx: &mut Context<Self>,
    ) {
        let server_key = LanguageServerLogKey::new(project, server_id);
        let server_state = self.language_servers.entry(server_key.clone()).or_insert_with(|| {
            let generation = self.next_server_generation;
            self.next_server_generation += 1;
            cx.notify();
            LanguageServerState {
                generation,
                name: None,
                worktree_id: None,
                server: server.as_ref().map(Arc::downgrade),
                rpc_state: None,
                log_messages: VecDeque::with_capacity(MAX_STORED_LOG_ENTRIES),
                trace_messages: VecDeque::with_capacity(MAX_STORED_LOG_ENTRIES),
                trace_level: TraceValue::Off,
                log_level: MessageType::LOG,
                io_logs_subscription: None,
                view_log_stream_refcounts: FxHashMap::default(),
            }
        });

        if let Some(name) = name {
            server_state.name = Some(name);
        }
        if let Some(worktree_id) = worktree_id {
            server_state.worktree_id = Some(worktree_id);
        }

        if let Some(server) = server {
            let is_new_server = match server_state.server() {
                Some(current_server) => !Arc::ptr_eq(&current_server, &server),
                None => true,
            };
            if is_new_server {
                server_state.server = Some(Arc::downgrade(&server));
                server_state.io_logs_subscription = None;
            }
            if server_state.io_logs_subscription.is_none() {
                let io_tx = self.io_tx.clone();
                server_state.io_logs_subscription = Some(server.on_io(move |io_kind, message| {
                    let observed_at = Instant::now();
                    io_tx.unbounded_send((server_key.clone(), io_kind, message.to_owned(), observed_at)).ok();
                }));
            }
        }
    }

    fn add_language_server_log(
        &mut self,
        key: &LanguageServerLogKey,
        typ: MessageType,
        message: &str,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        let language_server_state = self.get_language_server_state(key)?;

        let log_lines = &mut language_server_state.log_messages;
        let message = message.trim_end().to_owned();
        if let Some(new_message) =
            Self::push_new_message(log_lines, LogMessage { message, typ }, language_server_state.log_level)
        {
            cx.emit(Event::NewServerLogEntry { key: key.clone(), kind: LogKind::Logs, text: new_message });
        }
        Some(())
    }

    fn add_language_server_trace(
        &mut self,
        key: &LanguageServerLogKey,
        message: &str,
        verbose_info: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        let language_server_state = self.get_language_server_state(key)?;

        let log_lines = &mut language_server_state.trace_messages;
        if let Some(new_message) = Self::push_new_message(
            log_lines,
            TraceMessage { message: message.trim().to_owned(), is_verbose: false },
            TraceValue::Messages,
        ) {
            if let Some(verbose_message) = verbose_info {
                Self::push_new_message(
                    log_lines,
                    TraceMessage { message: verbose_message.to_owned(), is_verbose: true },
                    TraceValue::Verbose,
                );
            }
            cx.emit(Event::NewServerLogEntry { key: key.clone(), kind: LogKind::Trace, text: new_message });
        }
        Some(())
    }

    fn push_new_message<T: Message>(
        log_lines: &mut VecDeque<T>,
        message: T,
        current_severity: <T as Message>::Level,
    ) -> Option<String> {
        while log_lines.len() + 1 >= MAX_STORED_LOG_ENTRIES {
            log_lines.pop_front();
        }
        let visible = message.should_include(current_severity);

        let visible_message = visible.then(|| message.as_ref().to_owned());
        log_lines.push_back(message);
        visible_message
    }

    fn add_language_server_rpc(
        &mut self,
        key: &LanguageServerLogKey,
        kind: MessageKind,
        message: &str,
        observed_at: Instant,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(state) = self.get_language_server_state(key).and_then(|state| state.rpc_state.as_mut()) else {
            return;
        };

        let elapsed = state.request_tracker.observe(kind, message, observed_at);
        let header = state.header_state.header_for_message(kind, elapsed);

        let rpc_log_lines = &mut state.rpc_messages;
        while rpc_log_lines.len() + 1 >= MAX_STORED_LOG_ENTRIES {
            rpc_log_lines.pop_front();
        }
        let trimmed = message.trim();
        rpc_log_lines.push_back(RpcMessage {
            message: match &header {
                Some(header) => format!("{header}\n{trimmed}"),
                None => trimmed.to_owned(),
            },
        });

        if let Some(header) = header {
            cx.emit(Event::NewServerLogEntry { key: key.clone(), kind: LogKind::Rpc, text: header });
        }

        cx.emit(Event::NewServerLogEntry { key: key.clone(), kind: LogKind::Rpc, text: message.to_owned() });
    }

    fn remove_language_server(&mut self, key: &LanguageServerLogKey, cx: &mut Context<Self>) {
        self.language_servers.remove(key);
        cx.notify();
    }

    pub fn server_logs(&self, key: &LanguageServerLogKey) -> Option<&VecDeque<LogMessage>> {
        Some(&self.language_servers.get(key)?.log_messages)
    }

    pub fn server_trace(&self, key: &LanguageServerLogKey) -> Option<&VecDeque<TraceMessage>> {
        Some(&self.language_servers.get(key)?.trace_messages)
    }

    pub fn server_keys_for_project<'a>(
        &'a self,
        project: &'a WeakEntity<Project>,
    ) -> impl Iterator<Item = LanguageServerLogKey> + 'a {
        self.language_servers.keys().filter(move |key| key.is_for_project(project)).cloned()
    }

    pub fn has_server_logs(&self, server: &LanguageServerSelector, project: &WeakEntity<Project>) -> bool {
        self.language_servers.iter().any(|(key, state)| {
            key.is_for_project(project)
                && match server {
                    LanguageServerSelector::Id(id) => key.server_id == *id,
                    LanguageServerSelector::Name(name) => state.name.as_ref() == Some(name),
                }
        })
    }

    fn on_io(
        &mut self,
        key: &LanguageServerLogKey,
        io_kind: IoKind,
        message: &str,
        observed_at: Instant,
        cx: &mut Context<Self>,
    ) {
        let is_received = match io_kind {
            IoKind::StdOut => true,
            IoKind::StdIn => false,
            IoKind::StdErr => {
                self.add_language_server_log(key, MessageType::LOG, message, cx);
                return;
            }
        };

        let kind = if is_received { MessageKind::Receive } else { MessageKind::Send };

        self.add_language_server_rpc(key, kind, message, observed_at, cx);
        cx.notify();
    }

    pub fn retain_view_log_stream(&mut self, key: &LanguageServerLogKey, log_kind: LogKind) -> Option<()> {
        self.update_log_stream_ownership(key, log_kind, |state| {
            *state.view_log_stream_refcounts.entry(log_kind).or_default() += 1;
        })
    }

    pub fn release_view_log_stream(&mut self, key: &LanguageServerLogKey, log_kind: LogKind) -> Option<()> {
        self.update_log_stream_ownership(key, log_kind, |state| {
            match state.view_log_stream_refcounts.get_mut(&log_kind) {
                Some(refcount) if *refcount > 1 => *refcount -= 1,
                Some(_) => {
                    state.view_log_stream_refcounts.remove(&log_kind);
                }
                None => {}
            }
        })
    }

    fn update_log_stream_ownership(
        &mut self,
        key: &LanguageServerLogKey,
        log_kind: LogKind,
        update: impl FnOnce(&mut LanguageServerState),
    ) -> Option<()> {
        let state = self.get_language_server_state(key)?;
        update(state);
        if log_kind == LogKind::Rpc {
            state.synchronize_rpc_state();
        }
        Some(())
    }
}
