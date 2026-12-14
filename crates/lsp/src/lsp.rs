use std::any::TypeId;
use std::collections::BTreeSet;
use std::error;
use std::ffi::OsStr;
use std::ffi::OsString;
use std::fmt;
use std::fmt::Display;
use std::io::Write as _;
use std::mem;
use std::ops::DerefMut as _;
use std::path::Path;
use std::path::PathBuf;
use std::pin::Pin;
use std::process;
use std::sync::Arc;
use std::sync::Weak;
use std::sync::atomic::AtomicI32;
use std::sync::atomic::Ordering::SeqCst;
use std::task::Context;
use std::task::Poll;
use std::time::Duration;
use std::time::Instant;

use async_macos::command;
use async_macos::command::Child;
use async_macos::command::Stdio;
use exception::Exception;
use exception::exception;
use futures::AsyncBufReadExt as _;
use futures::AsyncRead;
use futures::AsyncWrite;
use futures::AsyncWriteExt as _;
use futures::FutureExt as _;
use futures::StreamExt as _;
use futures::channel::oneshot;
use futures::future;
use futures::future::Either;
use futures::io::BufReader;
use futures::io::BufWriter;
use futures::select;
use gpui::App;
use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::BackgroundExecutor;
use gpui::SharedString;
use gpui::Task;
use lsp_types::CancelParams;
use lsp_types::ClientCapabilities;
use lsp_types::ClientInfo;
use lsp_types::CodeActionClientCapabilities;
use lsp_types::CodeActionKind;
use lsp_types::CodeActionKindLiteralSupport;
use lsp_types::CodeActionLiteralSupport;
use lsp_types::CodeLensClientCapabilities;
use lsp_types::CodeLensWorkspaceClientCapabilities;
use lsp_types::CompletionClientCapabilities;
use lsp_types::CompletionItemCapability;
use lsp_types::CompletionItemTag;
use lsp_types::CompletionListCapability;
use lsp_types::DiagnosticClientCapabilities;
use lsp_types::DiagnosticServerCancellationData;
use lsp_types::DiagnosticTag;
use lsp_types::DiagnosticWorkspaceClientCapabilities;
use lsp_types::DidChangeConfigurationParams;
use lsp_types::DidChangeWatchedFilesClientCapabilities;
use lsp_types::DidChangeWorkspaceFoldersParams;
use lsp_types::DidCloseTextDocumentParams;
use lsp_types::DidOpenTextDocumentParams;
use lsp_types::DocumentColorClientCapabilities;
use lsp_types::DocumentHighlightClientCapabilities;
use lsp_types::DocumentLinkClientCapabilities;
use lsp_types::DocumentSymbolClientCapabilities;
use lsp_types::DynamicRegistrationClientCapabilities;
use lsp_types::ExecuteCommandClientCapabilities;
use lsp_types::FoldingRangeCapability;
use lsp_types::FoldingRangeClientCapabilities;
use lsp_types::FoldingRangeKind;
use lsp_types::FoldingRangeKindCapability;
use lsp_types::GeneralClientCapabilities;
use lsp_types::GotoCapability;
use lsp_types::HoverClientCapabilities;
use lsp_types::InitializeParams;
use lsp_types::InitializedParams;
use lsp_types::InlayHintClientCapabilities;
use lsp_types::InlayHintWorkspaceClientCapabilities;
use lsp_types::InsertTextMode;
use lsp_types::InsertTextModeSupport;
use lsp_types::MarkupKind;
use lsp_types::MessageActionItemCapabilities;
use lsp_types::NumberOrString;
use lsp_types::OneOf;
use lsp_types::PositionEncodingKind;
use lsp_types::PrepareSupportDefaultBehavior;
use lsp_types::PublishDiagnosticsClientCapabilities;
use lsp_types::RenameClientCapabilities;
use lsp_types::ResolveSupport;
use lsp_types::ResourceOperationKind;
use lsp_types::SemanticTokenModifier;
use lsp_types::SemanticTokenType;
use lsp_types::SemanticTokensClientCapabilities;
use lsp_types::SemanticTokensClientCapabilitiesRequests;
use lsp_types::SemanticTokensFullOptions;
use lsp_types::SemanticTokensWorkspaceClientCapabilities;
use lsp_types::ServerCapabilities;
use lsp_types::ShowDocumentClientCapabilities;
use lsp_types::ShowMessageRequestClientCapabilities;
use lsp_types::TagSupport;
use lsp_types::TextDocumentClientCapabilities;
use lsp_types::TextDocumentIdentifier;
use lsp_types::TextDocumentItem;
use lsp_types::TextDocumentSyncClientCapabilities;
use lsp_types::TokenFormat;
use lsp_types::Uri;
use lsp_types::WindowClientCapabilities;
use lsp_types::WorkspaceClientCapabilities;
use lsp_types::WorkspaceEditClientCapabilities;
use lsp_types::WorkspaceFileOperationsClientCapabilities;
use lsp_types::WorkspaceFolder;
use lsp_types::WorkspaceFoldersChangeEvent;
use lsp_types::WorkspaceSymbolClientCapabilities;
use lsp_types::error_codes::CONTENT_MODIFIED;
use lsp_types::error_codes::REQUEST_FAILED;
use lsp_types::error_codes::SERVER_CANCELLED;
use lsp_types::notification;
use lsp_types::request;
use notification::DidChangeWorkspaceFolders;
use parking_lot::Mutex;
use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use serde::Deserialize;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::json;
use serde_json::value::RawValue;

mod input_handler;

const JSON_RPC_VERSION: &str = "2.0";
const CONTENT_LEN_HEADER: &str = "Content-Length: ";

/// How long to wait for responses from language servers.
pub const LSP_REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// The shutdown timeout for LSP servers.
const SERVER_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

pub fn workspace_folder_for_uri(uri: Uri) -> WorkspaceFolder {
    let name = uri
        .to_file_path()
        .ok()
        .map(|path| {
            let name = path.file_name().unwrap_or(path.as_os_str());
            name.to_string_lossy().into_owned()
        })
        .filter(|name| !name.is_empty())
        .or_else(|| {
            uri.path_segments()
                .and_then(|mut segments| segments.rfind(|segment| !segment.is_empty()))
                .map(str::to_owned)
        })
        .unwrap_or_else(|| uri.as_str().to_owned());

    WorkspaceFolder { uri, name }
}

type NotificationHandler = Box<dyn Send + FnMut(Option<RequestId>, Value, &mut AsyncApp)>;
type PendingRespondTasks = Arc<Mutex<FxHashMap<RequestId, Task<()>>>>;
type ResponseHandler = Box<dyn Send + FnOnce(Result<String, ResponseError>) -> Task<()>>;
type IoHandler = Box<dyn Send + FnMut(IoKind, &str)>;

/// Kind of language server stdio given to an IO handler.
#[derive(Debug, Clone, Copy)]
pub enum IoKind {
    StdOut,
    StdIn,
    StdErr,
}

/// Represents a launchable language server. This can either be a standalone binary or the path
/// to a runtime with arguments to instruct it to launch the actual language server file.
#[derive(Clone, Debug, Serialize)]
pub struct LanguageServerBinary {
    pub path: PathBuf,
    pub arguments: Vec<OsString>,
    pub env: Option<FxHashMap<String, String>>,
}

/// Requests, responses, and notifications share one queue so the server sees them in send order;
/// notifications are serialized lazily off the caller's thread.
enum OutboundMessage {
    Serialized(String),
    PendingSerialization(Box<dyn FnOnce() -> String + Send + Sync>),
}

/// A running language server process.
pub struct LanguageServer {
    server_id: LanguageServerId,
    next_id: AtomicI32,
    outbound_tx: async_channel::Sender<OutboundMessage>,
    name: LanguageServerName,
    version: Option<SharedString>,
    process_name: Arc<str>,
    binary: LanguageServerBinary,
    capabilities: RwLock<ServerCapabilities>,
    /// Shown in the server logs; kept as the sent message to avoid cloning (can be large, e.g. JSON schemas).
    configuration: Arc<DidChangeConfigurationParams>,
    code_action_kinds: Option<Vec<CodeActionKind>>,
    notification_handlers: Arc<Mutex<FxHashMap<&'static str, NotificationHandler>>>,
    response_handlers: Arc<Mutex<Option<FxHashMap<RequestId, ResponseHandler>>>>,
    /// Tasks spawned by `on_custom_request` to compute responses. Tracked so that
    /// incoming `$/cancelRequest` notifications can cancel them by dropping the task.
    pending_respond_tasks: PendingRespondTasks,
    io_handlers: Arc<Mutex<FxHashMap<i32, IoHandler>>>,
    executor: BackgroundExecutor,
    #[allow(clippy::type_complexity)]
    io_tasks: Mutex<Option<(Task<Option<()>>, Task<Option<()>>)>>,
    output_done_rx: Mutex<Option<oneshot::Receiver<()>>>,
    server: Arc<Mutex<Option<Child>>>,
    workspace_folders: Option<Arc<Mutex<BTreeSet<Uri>>>>,
    root_uri: Uri,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum LanguageServerSelector {
    Id(LanguageServerId),
    Name(LanguageServerName),
}

/// Identifies a running language server.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(transparent)]
pub struct LanguageServerId(pub usize);

/// A name of a language server.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(transparent)]
pub struct LanguageServerName(pub SharedString);

impl Display for LanguageServerName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Display::fmt(&self.0, f)
    }
}

impl AsRef<str> for LanguageServerName {
    fn as_ref(&self) -> &str {
        self.0.as_ref()
    }
}

impl AsRef<OsStr> for LanguageServerName {
    fn as_ref(&self) -> &OsStr {
        self.0.as_ref().as_ref()
    }
}

impl LanguageServerName {
    pub const fn new_static(s: &'static str) -> Self {
        Self(SharedString::new_static(s))
    }
}

impl<'a> From<&'a str> for LanguageServerName {
    fn from(str: &'a str) -> LanguageServerName {
        LanguageServerName(str.to_owned().into())
    }
}

impl PartialEq<str> for LanguageServerName {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

/// Handle to a language server RPC activity subscription.
pub enum Subscription {
    Notification {
        method: &'static str,
        notification_handlers: Option<Weak<Mutex<FxHashMap<&'static str, NotificationHandler>>>>,
    },
    Io {
        id: i32,
        io_handlers: Option<Weak<Mutex<FxHashMap<i32, IoHandler>>>>,
    },
}

#[derive(Debug, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId {
    Int(i32),
    Str(String),
}

fn is_unit<T: 'static>(_: &T) -> bool {
    TypeId::of::<T>() == TypeId::of::<()>()
}

fn deserialize_params<T: DeserializeOwned + 'static>(params: Value) -> serde_json::Result<T> {
    if TypeId::of::<T>() == TypeId::of::<()>() {
        serde_json::from_value(Value::Null)
    } else {
        serde_json::from_value(params)
    }
}

fn deserialize_result<T: DeserializeOwned + 'static>(result: &str) -> serde_json::Result<T> {
    if TypeId::of::<T>() == TypeId::of::<()>() { serde_json::from_str("null") } else { serde_json::from_str(result) }
}

#[derive(Serialize, Deserialize)]
struct Request<'a, T>
where
    T: 'static,
{
    jsonrpc: &'static str,
    id: RequestId,
    method: &'a str,
    #[serde(default, skip_serializing_if = "is_unit")]
    params: T,
}

/// Language server protocol RPC request response message before it is deserialized into a concrete type.
#[derive(Serialize, Deserialize)]
struct AnyResponse<'a> {
    jsonrpc: &'a str,
    id: RequestId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<ResponseError>,
    #[serde(borrow, skip_serializing_if = "Option::is_none")]
    result: Option<&'a RawValue>,
}

#[derive(Serialize)]
struct Response<T> {
    jsonrpc: &'static str,
    id: RequestId,
    #[serde(flatten)]
    value: LspResult<T>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum LspResult<T> {
    #[serde(rename = "result")]
    Ok(Option<T>),
    Error(Option<ResponseError>),
}

#[derive(Serialize, Deserialize)]
struct Notification<'a, T>
where
    T: 'static,
{
    jsonrpc: &'static str,
    #[serde(borrow)]
    method: &'a str,
    #[serde(default, skip_serializing_if = "is_unit")]
    params: T,
}

/// Language server RPC notification message before it is deserialized into a concrete type.
#[derive(Debug, Clone, Deserialize)]
struct NotificationOrRequest {
    #[serde(default)]
    id: Option<RequestId>,
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "i64", into = "i64")]
enum ResponseErrorCode {
    ParseError,
    MethodNotFound,
    RequestFailed,
    ServerCancelled,
    ContentModified,
    Other(i64),
}

impl From<i64> for ResponseErrorCode {
    fn from(code: i64) -> Self {
        match code {
            -32700 => Self::ParseError,
            -32601 => Self::MethodNotFound,
            REQUEST_FAILED => Self::RequestFailed,
            SERVER_CANCELLED => Self::ServerCancelled,
            CONTENT_MODIFIED => Self::ContentModified,
            code => Self::Other(code),
        }
    }
}

impl From<ResponseErrorCode> for i64 {
    fn from(code: ResponseErrorCode) -> Self {
        match code {
            ResponseErrorCode::ParseError => -32700,
            ResponseErrorCode::MethodNotFound => -32601,
            ResponseErrorCode::RequestFailed => REQUEST_FAILED,
            ResponseErrorCode::ServerCancelled => SERVER_CANCELLED,
            ResponseErrorCode::ContentModified => CONTENT_MODIFIED,
            ResponseErrorCode::Other(code) => code,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct ResponseError {
    code: ResponseErrorCode,
    message: String,
    #[serde(default)]
    data: Option<Value>,
}

impl ResponseError {
    fn new(code: ResponseErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), data: None }
    }

    fn into_exception(self) -> RequestException {
        let exception = exception!("{}", self.message);
        if self.is_protocol_error() {
            RequestException::Other(exception)
        } else if self.should_retrigger() {
            RequestException::Retrigger(exception)
        } else if self.is_request_denied() {
            RequestException::Denied(exception)
        } else {
            RequestException::Failed(exception)
        }
    }

    fn method_not_found(method: &str) -> Self {
        Self::new(ResponseErrorCode::MethodNotFound, format!("Unrecognized method `{method}`"))
    }

    fn is_request_denied(&self) -> bool {
        self.code == ResponseErrorCode::ServerCancelled || self.code == ResponseErrorCode::ContentModified
    }

    /// The server rejected the request itself (parse, invalid request/params, unknown method),
    /// as opposed to failing to produce a result.
    fn is_protocol_error(&self) -> bool {
        matches!(i64::from(self.code), -32700 | -32600 | -32601 | -32602)
    }

    fn should_retrigger(&self) -> bool {
        self.code == ResponseErrorCode::ServerCancelled
            && self
                .data
                .clone()
                .and_then(|data| match serde_json::from_value::<DiagnosticServerCancellationData>(data) {
                    Ok(data) => Some(data),
                    Err(error) => {
                        log::error!("{error:#}");
                        None
                    }
                })
                .is_none_or(|data| data.retrigger_request)
    }
}

/// Why a request has no result.
#[derive(Debug, Clone)]
pub enum RequestException {
    /// The server cancelled the request and asks for it again.
    Retrigger(Exception),
    /// The server cancelled the request, or its content was modified meanwhile.
    Denied(Exception),
    /// The server answered with any other error of its own, so it is working.
    Failed(Exception),
    /// No usable answer: timeout, dead connection, malformed response, or the server rejected the
    /// request itself (parse error, invalid request or params, unknown method).
    Other(Exception),
}

impl RequestException {
    /// Replaces the exception, usually to stack context on it, keeping the variant.
    pub fn map(self, f: impl FnOnce(Exception) -> Exception) -> Self {
        match self {
            Self::Retrigger(exception) => Self::Retrigger(f(exception)),
            Self::Denied(exception) => Self::Denied(f(exception)),
            Self::Failed(exception) => Self::Failed(f(exception)),
            Self::Other(exception) => Self::Other(f(exception)),
        }
    }
}

/// Formats as its exception does.
impl Display for RequestException {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Retrigger(exception) | Self::Denied(exception) | Self::Failed(exception) | Self::Other(exception) => {
                Display::fmt(exception, f)
            }
        }
    }
}

impl From<RequestException> for Exception {
    fn from(error: RequestException) -> Self {
        match error {
            RequestException::Retrigger(exception)
            | RequestException::Denied(exception)
            | RequestException::Failed(exception)
            | RequestException::Other(exception) => exception,
        }
    }
}

impl From<Exception> for RequestException {
    fn from(exception: Exception) -> Self {
        Self::Other(exception)
    }
}

impl Display for ResponseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl error::Error for ResponseError {}

#[derive(Debug)]
pub enum ConnectionResult<O> {
    Timeout,
    ConnectionReset,
    Result(Result<O, RequestException>),
}

impl<O> ConnectionResult<O> {
    pub fn into_response(self) -> Result<O, RequestException> {
        match self {
            ConnectionResult::Timeout => Err(exception!("Request timed out").into()),
            ConnectionResult::ConnectionReset => Err(exception!("Server reset the connection").into()),
            ConnectionResult::Result(r) => r,
        }
    }
}

pub trait LspRequestFuture<O>: Future<Output = ConnectionResult<O>> {
    fn id(&self) -> i32;
}

struct LspRequest<F> {
    id: i32,
    request: F,
}

impl<F> LspRequest<F> {
    pub(crate) const fn new(id: i32, request: F) -> Self {
        Self { id, request }
    }
}

impl<F: Future> Future for LspRequest<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        // SAFETY: This is standard pin projection, we're pinned so our fields must be pinned.
        let inner = unsafe { Pin::new_unchecked(&mut self.get_unchecked_mut().request) };
        inner.poll(cx)
    }
}

impl<F, O> LspRequestFuture<O> for LspRequest<F>
where
    F: Future<Output = ConnectionResult<O>>,
{
    fn id(&self) -> i32 {
        self.id
    }
}

/// Combined capabilities of the server and the adapter.
#[derive(Debug, Clone, Copy)]
pub struct AdapterServerCapabilities<'a> {
    // Reported capabilities by the server
    pub server_capabilities: &'a ServerCapabilities,
    // List of code actions supported by the LspAdapter matching the server
    pub code_action_kinds: Option<&'a [CodeActionKind]>,
}

// Standard token types, see the LSP spec `semanticTokenTypes`.
const SEMANTIC_TOKEN_TYPES: &[SemanticTokenType] = &[
    SemanticTokenType::NAMESPACE,
    SemanticTokenType::CLASS,
    SemanticTokenType::ENUM,
    SemanticTokenType::INTERFACE,
    SemanticTokenType::STRUCT,
    SemanticTokenType::TYPE_PARAMETER,
    SemanticTokenType::TYPE,
    SemanticTokenType::PARAMETER,
    SemanticTokenType::VARIABLE,
    SemanticTokenType::PROPERTY,
    SemanticTokenType::ENUM_MEMBER,
    SemanticTokenType::DECORATOR,
    SemanticTokenType::FUNCTION,
    SemanticTokenType::METHOD,
    SemanticTokenType::MACRO,
    SemanticTokenType::new("label"), // Not in the spec, but in the docs.
    SemanticTokenType::COMMENT,
    SemanticTokenType::STRING,
    SemanticTokenType::KEYWORD,
    SemanticTokenType::NUMBER,
    SemanticTokenType::REGEXP,
    SemanticTokenType::OPERATOR,
    SemanticTokenType::MODIFIER, // Only in the spec, not in the docs.
    // Language specific things below.
    // C#
    SemanticTokenType::EVENT,
    // Rust
    SemanticTokenType::new("lifetime"),
];
const SEMANTIC_TOKEN_MODIFIERS: &[SemanticTokenModifier] = &[
    SemanticTokenModifier::DECLARATION,
    SemanticTokenModifier::DEFINITION,
    SemanticTokenModifier::READONLY,
    SemanticTokenModifier::STATIC,
    SemanticTokenModifier::DEPRECATED,
    SemanticTokenModifier::ABSTRACT,
    SemanticTokenModifier::ASYNC,
    SemanticTokenModifier::MODIFICATION,
    SemanticTokenModifier::DOCUMENTATION,
    SemanticTokenModifier::DEFAULT_LIBRARY,
    // Language specific things below.
    // Rust
    SemanticTokenModifier::new("constant"),
    // Go: gopls 0.24 returns only the modifiers the client declares.
    SemanticTokenModifier::new("format"),
    SemanticTokenModifier::new("signature"),
    SemanticTokenModifier::new("shadowing"),
    SemanticTokenModifier::new("array"),
    SemanticTokenModifier::new("bool"),
    SemanticTokenModifier::new("chan"),
    SemanticTokenModifier::new("interface"),
    SemanticTokenModifier::new("map"),
    SemanticTokenModifier::new("number"),
    SemanticTokenModifier::new("pointer"),
    SemanticTokenModifier::new("slice"),
    SemanticTokenModifier::new("string"),
    SemanticTokenModifier::new("struct"),
];

impl LanguageServer {
    /// Starts a language server process.
    /// A request_timeout of zero or Duration::MAX indicates an indefinite timeout.
    pub fn new(
        stderr_capture: &Arc<Mutex<Option<String>>>,
        server_id: LanguageServerId,
        server_name: LanguageServerName,
        binary: LanguageServerBinary,
        root_path: &Path,
        code_action_kinds: Option<Vec<CodeActionKind>>,
        workspace_folders: Option<Arc<Mutex<BTreeSet<Uri>>>>,
        cx: &mut AsyncApp,
    ) -> Result<Self, Exception> {
        let working_dir =
            if root_path.is_dir() { root_path } else { root_path.parent().unwrap_or_else(|| Path::new("/")) };
        let root_uri =
            Uri::from_file_path(working_dir).map_err(|()| exception!("{working_dir:?} is not a valid URI"))?;
        log::info!(
            "starting language server process. binary path: \
            {:?}, working directory: {:?}, args: {:?}",
            binary.path,
            working_dir,
            binary.arguments
        );
        let mut command = command::new_command(&binary.path);
        command
            .current_dir(working_dir)
            .args(&binary.arguments)
            .envs(binary.env.clone().unwrap_or_default())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut server =
            command.spawn().map_err(|error| exception!(source = error, "failed to spawn command {command:?}"))?;

        let stdin = server.stdin.take().expect("stdin is piped");
        let stdout = server.stdout.take().expect("stdout is piped");
        let stderr = server.stderr.take().expect("stderr is piped");
        let server = Self::new_internal(
            server_id,
            server_name,
            stdin,
            stdout,
            Some(stderr),
            stderr_capture,
            Some(server),
            code_action_kinds,
            binary,
            root_uri,
            workspace_folders,
            cx,
            move |notification| {
                log::info!(
                    "Language server with id {} sent unhandled notification {}:\n{}",
                    server_id,
                    notification.method,
                    serde_json::to_string_pretty(&notification.params).expect("json value serializes"),
                );
                false
            },
        );

        Ok(server)
    }

    fn new_internal<Stdin, Stdout, Stderr, F>(
        server_id: LanguageServerId,
        server_name: LanguageServerName,
        stdin: Stdin,
        stdout: Stdout,
        stderr: Option<Stderr>,
        stderr_capture: &Arc<Mutex<Option<String>>>,
        server: Option<Child>,
        code_action_kinds: Option<Vec<CodeActionKind>>,
        binary: LanguageServerBinary,
        root_uri: Uri,
        workspace_folders: Option<Arc<Mutex<BTreeSet<Uri>>>>,
        cx: &AsyncApp,
        on_unhandled_notification: F,
    ) -> Self
    where
        Stdin: AsyncWrite + Unpin + Send + 'static,
        Stdout: AsyncRead + Unpin + Send + 'static,
        Stderr: AsyncRead + Unpin + Send + 'static,
        F: Fn(&NotificationOrRequest) -> bool + 'static + Send + Sync + Clone,
    {
        let (outbound_tx, outbound_rx) = async_channel::unbounded::<OutboundMessage>();
        let (serialized_tx, serialized_rx) = async_channel::unbounded::<String>();
        let (output_done_tx, output_done_rx) = oneshot::channel::<()>();
        let notification_handlers = Arc::new(Mutex::new(FxHashMap::<_, NotificationHandler>::default()));
        let response_handlers = Arc::new(Mutex::new(Some(FxHashMap::<_, ResponseHandler>::default())));
        let pending_respond_tasks = PendingRespondTasks::default();
        let io_handlers = Arc::new(Mutex::new(FxHashMap::default()));

        let stdout_input_task = cx.spawn({
            let unhandled_notification_wrapper = {
                let response_channel = outbound_tx.clone();
                async move |msg: NotificationOrRequest| {
                    let did_handle = on_unhandled_notification(&msg);
                    if !did_handle && let Some(message_id) = msg.id {
                        let response = AnyResponse {
                            jsonrpc: JSON_RPC_VERSION,
                            id: message_id,
                            error: Some(ResponseError::method_not_found(&msg.method)),
                            result: None,
                        };
                        if let Ok(response) = serde_json::to_string(&response) {
                            response_channel.send(OutboundMessage::Serialized(response)).await.ok();
                        }
                    }
                }
            };
            let notification_handlers = Arc::clone(&notification_handlers);
            let response_handlers = Arc::clone(&response_handlers);
            let io_handlers = Arc::clone(&io_handlers);
            let pending_respond_tasks = Arc::clone(&pending_respond_tasks);
            async move |cx| match Self::handle_incoming_messages(
                stdout,
                unhandled_notification_wrapper,
                notification_handlers,
                response_handlers,
                pending_respond_tasks,
                io_handlers,
                cx,
            )
            .await
            {
                Ok(value) => Some(value),
                Err(error) => {
                    log::error!("{error:#}");
                    None
                }
            }
        });
        let stderr_input_task = stderr.map_or_else(
            || Task::ready(None),
            |stderr| {
                let io_handlers = Arc::clone(&io_handlers);
                let stderr_captures = Arc::clone(stderr_capture);
                cx.background_spawn(async move {
                    match Self::handle_stderr(stderr, io_handlers, stderr_captures).await {
                        Ok(value) => Some(value),
                        Err(error) => {
                            log::error!("{error:#}");
                            None
                        }
                    }
                })
            },
        );
        let input_task = cx.background_spawn(async move {
            let (stdout, stderr) = futures::join!(stdout_input_task, stderr_input_task);
            stdout.or(stderr)
        });
        let output_task = cx.background_spawn({
            let outgoing = Self::handle_outgoing_messages(
                stdin,
                serialized_rx,
                output_done_tx,
                Arc::clone(&response_handlers),
                Arc::clone(&io_handlers),
            );
            async move {
                match outgoing.await {
                    Ok(value) => Some(value),
                    Err(error) => {
                        log::error!("{error:#}");
                        None
                    }
                }
            }
        });

        let configuration = DidChangeConfigurationParams { settings: Value::Null }.into();

        cx.background_spawn(async move {
            while let Ok(message) = outbound_rx.recv().await {
                let serialized = match message {
                    OutboundMessage::Serialized(message) => message,
                    OutboundMessage::PendingSerialization(serialize) => serialize(),
                };
                let Ok(()) = serialized_tx.send(serialized).await else {
                    return;
                };
            }
            serialized_tx.close();
        })
        .detach();
        Self {
            server_id,
            notification_handlers,
            response_handlers,
            pending_respond_tasks,
            io_handlers,
            name: server_name,
            version: None,
            process_name: binary.path.file_name().map_or_default(|name| Arc::from(name.to_string_lossy())),
            binary,
            capabilities: RwLock::default(),
            configuration,
            code_action_kinds,
            next_id: AtomicI32::default(),
            outbound_tx,
            executor: cx.background_executor().clone(),
            io_tasks: Mutex::new(Some((input_task, output_task))),
            output_done_rx: Mutex::new(Some(output_done_rx)),
            server: Arc::new(Mutex::new(server)),
            workspace_folders,
            root_uri,
        }
    }

    /// List of code action kinds this language server reports being able to emit.
    pub fn code_action_kinds(&self) -> Option<&[CodeActionKind]> {
        self.code_action_kinds.as_deref()
    }

    async fn handle_incoming_messages<Stdout>(
        stdout: Stdout,
        on_unhandled_notification: impl AsyncFn(NotificationOrRequest) + 'static + Send,
        notification_handlers: Arc<Mutex<FxHashMap<&'static str, NotificationHandler>>>,
        response_handlers: Arc<Mutex<Option<FxHashMap<RequestId, ResponseHandler>>>>,
        pending_respond_tasks: PendingRespondTasks,
        io_handlers: Arc<Mutex<FxHashMap<i32, IoHandler>>>,
        cx: &mut AsyncApp,
    ) -> Result<(), Exception>
    where
        Stdout: AsyncRead + Unpin + Send + 'static,
    {
        let stdout = BufReader::new(stdout);
        let _clear_response_handlers = gpui::defer({
            let response_handlers = Arc::clone(&response_handlers);
            move || {
                response_handlers.lock().take();
            }
        });
        let mut input_handler =
            input_handler::LspStdoutHandler::new(stdout, response_handlers, io_handlers, cx.background_executor());

        while let Some(msg) = input_handler.incoming_messages.next().await {
            if msg.method == <notification::Cancel as notification::Notification>::METHOD {
                if let Some(params) = msg.params
                    && let Ok(cancel_params) = serde_json::from_value::<CancelParams>(params)
                {
                    let id = match cancel_params.id {
                        NumberOrString::Number(id) => RequestId::Int(id),
                        NumberOrString::String(id) => RequestId::Str(id),
                    };
                    pending_respond_tasks.lock().remove(&id);
                }
                continue;
            }

            let unhandled_message = {
                let mut notification_handlers = notification_handlers.lock();
                if let Some(handler) = notification_handlers.get_mut(msg.method.as_str()) {
                    handler(msg.id, msg.params.unwrap_or(Value::Null), cx);
                    None
                } else {
                    Some(msg)
                }
            };

            if let Some(msg) = unhandled_message {
                on_unhandled_notification(msg).await;
            }

            // Don't starve the main thread when receiving lots of notifications at once.
            async_macos::yield_now().await;
        }
        input_handler.loop_handle.await
    }

    async fn handle_stderr<Stderr>(
        stderr: Stderr,
        io_handlers: Arc<Mutex<FxHashMap<i32, IoHandler>>>,
        stderr_capture: Arc<Mutex<Option<String>>>,
    ) -> Result<(), Exception>
    where
        Stderr: AsyncRead + Unpin + Send + 'static,
    {
        let mut stderr = BufReader::new(stderr);
        let mut buffer = Vec::new();

        loop {
            buffer.clear();

            let bytes_read = stderr.read_until(b'\n', &mut buffer).await?;
            if bytes_read == 0 {
                return Ok(());
            }

            if let Ok(message) = std::str::from_utf8(&buffer) {
                log::trace!("incoming stderr message:{message}");
                for handler in io_handlers.lock().values_mut() {
                    handler(IoKind::StdErr, message);
                }

                if let Some(stderr) = stderr_capture.lock().as_mut() {
                    stderr.push_str(message);
                }
            }

            // Don't starve the main thread when receiving lots of messages at once.
            async_macos::yield_now().await;
        }
    }

    async fn handle_outgoing_messages<Stdin>(
        stdin: Stdin,
        outbound_rx: async_channel::Receiver<String>,
        output_done_tx: oneshot::Sender<()>,
        response_handlers: Arc<Mutex<Option<FxHashMap<RequestId, ResponseHandler>>>>,
        io_handlers: Arc<Mutex<FxHashMap<i32, IoHandler>>>,
    ) -> Result<(), Exception>
    where
        Stdin: AsyncWrite + Unpin + Send + 'static,
    {
        let mut stdin = BufWriter::new(stdin);
        let _clear_response_handlers = gpui::defer({
            let response_handlers = Arc::clone(&response_handlers);
            move || {
                response_handlers.lock().take();
            }
        });
        let mut content_len_buffer = Vec::new();
        while let Ok(message) = outbound_rx.recv().await {
            log::trace!("outgoing message:{message}");
            for handler in io_handlers.lock().values_mut() {
                handler(IoKind::StdIn, &message);
            }

            content_len_buffer.clear();
            write!(content_len_buffer, "{}", message.len()).expect("writing to a Vec can't fail");
            stdin.write_all(CONTENT_LEN_HEADER.as_bytes()).await?;
            stdin.write_all(&content_len_buffer).await?;
            stdin.write_all(b"\r\n\r\n").await?;
            stdin.write_all(message.as_bytes()).await?;
            stdin.flush().await?;
        }
        drop(output_done_tx);
        Ok(())
    }

    pub fn default_initialize_params(&self) -> InitializeParams {
        let workspace_folders = self.workspace_folders.as_ref().map_or_else(
            || vec![workspace_folder_for_uri(self.root_uri.clone())],
            |folders| folders.lock().iter().cloned().map(workspace_folder_for_uri).collect(),
        );

        InitializeParams {
            process_id: Some(process::id()),
            root_uri: Some(self.root_uri.clone()),
            initialization_options: None,
            capabilities: ClientCapabilities {
                general: Some(GeneralClientCapabilities {
                    position_encodings: Some(vec![PositionEncodingKind::UTF16]),
                }),
                workspace: Some(WorkspaceClientCapabilities {
                    configuration: Some(true),
                    did_change_watched_files: Some(DidChangeWatchedFilesClientCapabilities {
                        dynamic_registration: Some(true),
                        relative_pattern_support: Some(true),
                    }),
                    did_change_configuration: Some(DynamicRegistrationClientCapabilities {
                        dynamic_registration: Some(true),
                    }),
                    workspace_folders: Some(true),
                    symbol: Some(WorkspaceSymbolClientCapabilities {
                        resolve_support: None,
                        dynamic_registration: Some(true),
                        ..WorkspaceSymbolClientCapabilities::default()
                    }),
                    inlay_hint: Some(InlayHintWorkspaceClientCapabilities { refresh_support: Some(true) }),
                    diagnostics: Some(DiagnosticWorkspaceClientCapabilities { refresh_support: Some(true) }),
                    code_lens: Some(CodeLensWorkspaceClientCapabilities { refresh_support: Some(true) }),
                    workspace_edit: Some(WorkspaceEditClientCapabilities {
                        resource_operations: Some(vec![
                            ResourceOperationKind::Create,
                            ResourceOperationKind::Rename,
                            ResourceOperationKind::Delete,
                        ]),
                        document_changes: Some(true),
                        snippet_edit_support: Some(true),
                        ..WorkspaceEditClientCapabilities::default()
                    }),
                    file_operations: Some(WorkspaceFileOperationsClientCapabilities {
                        dynamic_registration: Some(true),
                        did_rename: Some(true),
                        will_rename: Some(true),
                        ..WorkspaceFileOperationsClientCapabilities::default()
                    }),
                    apply_edit: Some(true),
                    execute_command: Some(ExecuteCommandClientCapabilities { dynamic_registration: Some(true) }),
                    semantic_tokens: Some(SemanticTokensWorkspaceClientCapabilities { refresh_support: Some(true) }),
                    ..WorkspaceClientCapabilities::default()
                }),
                text_document: Some(TextDocumentClientCapabilities {
                    definition: Some(GotoCapability { link_support: Some(true), dynamic_registration: Some(true) }),
                    document_highlight: Some(DocumentHighlightClientCapabilities { dynamic_registration: Some(true) }),
                    code_action: Some(CodeActionClientCapabilities {
                        code_action_literal_support: Some(CodeActionLiteralSupport {
                            code_action_kind: CodeActionKindLiteralSupport {
                                value_set: vec![
                                    CodeActionKind::REFACTOR,
                                    CodeActionKind::QUICKFIX,
                                    CodeActionKind::SOURCE,
                                ],
                            },
                        }),
                        data_support: Some(true),
                        resolve_support: Some(ResolveSupport {
                            properties: vec![
                                "kind".into(),
                                "diagnostics".into(),
                                "isPreferred".into(),
                                "disabled".into(),
                                "edit".into(),
                                "command".into(),
                            ],
                        }),
                        dynamic_registration: Some(true),
                        ..CodeActionClientCapabilities::default()
                    }),
                    completion: Some(CompletionClientCapabilities {
                        completion_item: Some(CompletionItemCapability {
                            snippet_support: Some(true),
                            resolve_support: Some(ResolveSupport {
                                properties: vec![
                                    "additionalTextEdits".into(),
                                    "command".into(),
                                    "detail".into(),
                                    "documentation".into(),
                                    // NB: Do not have this resolved, otherwise ed becomes slow to complete things
                                    // "textEdit".to_string(),
                                ],
                            }),
                            deprecated_support: Some(true),
                            tag_support: Some(TagSupport { value_set: vec![CompletionItemTag::DEPRECATED] }),
                            insert_replace_support: Some(true),
                            label_details_support: Some(true),
                            insert_text_mode_support: Some(InsertTextModeSupport {
                                value_set: vec![InsertTextMode::AS_IS, InsertTextMode::ADJUST_INDENTATION],
                            }),
                            documentation_format: Some(vec![MarkupKind::Markdown, MarkupKind::PlainText]),
                            ..CompletionItemCapability::default()
                        }),
                        insert_text_mode: Some(InsertTextMode::ADJUST_INDENTATION),
                        completion_list: Some(CompletionListCapability {
                            item_defaults: Some(vec![
                                "commitCharacters".into(),
                                "editRange".into(),
                                "insertTextMode".into(),
                                "insertTextFormat".into(),
                                "data".into(),
                            ]),
                        }),
                        context_support: Some(true),
                        dynamic_registration: Some(true),
                        ..CompletionClientCapabilities::default()
                    }),
                    rename: Some(RenameClientCapabilities {
                        prepare_support: Some(true),
                        prepare_support_default_behavior: Some(PrepareSupportDefaultBehavior::IDENTIFIER),
                        dynamic_registration: Some(true),
                        ..RenameClientCapabilities::default()
                    }),
                    hover: Some(HoverClientCapabilities {
                        content_format: Some(vec![MarkupKind::Markdown]),
                        dynamic_registration: Some(true),
                    }),
                    inlay_hint: Some(InlayHintClientCapabilities {
                        resolve_support: Some(ResolveSupport {
                            properties: vec![
                                "textEdits".into(),
                                "tooltip".into(),
                                "label.tooltip".into(),
                                "label.location".into(),
                                "label.command".into(),
                            ],
                        }),
                        dynamic_registration: Some(true),
                    }),
                    semantic_tokens: Some(SemanticTokensClientCapabilities {
                        dynamic_registration: Some(true),
                        requests: SemanticTokensClientCapabilitiesRequests {
                            range: None,
                            full: Some(SemanticTokensFullOptions::Delta { delta: Some(true) }),
                        },
                        token_types: SEMANTIC_TOKEN_TYPES.to_vec(),
                        token_modifiers: SEMANTIC_TOKEN_MODIFIERS.to_vec(),
                        formats: vec![TokenFormat::RELATIVE],
                        overlapping_token_support: Some(true),
                        multiline_token_support: Some(true),
                        server_cancel_support: Some(true),
                        augments_syntax_tokens: Some(true),
                    }),
                    publish_diagnostics: Some(PublishDiagnosticsClientCapabilities {
                        related_information: Some(true),
                        version_support: Some(true),
                        data_support: Some(true),
                        tag_support: Some(TagSupport {
                            value_set: vec![DiagnosticTag::UNNECESSARY, DiagnosticTag::DEPRECATED],
                        }),
                        code_description_support: Some(true),
                    }),
                    formatting: Some(DynamicRegistrationClientCapabilities { dynamic_registration: Some(true) }),
                    range_formatting: Some(DynamicRegistrationClientCapabilities { dynamic_registration: Some(true) }),
                    on_type_formatting: Some(DynamicRegistrationClientCapabilities {
                        dynamic_registration: Some(true),
                    }),
                    synchronization: Some(TextDocumentSyncClientCapabilities {
                        did_save: Some(true),
                        dynamic_registration: Some(true),
                        ..TextDocumentSyncClientCapabilities::default()
                    }),
                    code_lens: Some(CodeLensClientCapabilities { dynamic_registration: Some(true) }),
                    document_symbol: Some(DocumentSymbolClientCapabilities {
                        hierarchical_document_symbol_support: Some(true),
                        dynamic_registration: Some(true),
                        ..DocumentSymbolClientCapabilities::default()
                    }),
                    diagnostic: Some(DiagnosticClientCapabilities {
                        dynamic_registration: Some(true),
                        related_document_support: Some(true),
                        markup_message_support: Some(true),
                    }),
                    color_provider: Some(DocumentColorClientCapabilities { dynamic_registration: Some(true) }),
                    document_link: Some(DocumentLinkClientCapabilities {
                        dynamic_registration: Some(true),
                        tooltip_support: Some(true),
                    }),
                    folding_range: Some(FoldingRangeClientCapabilities {
                        dynamic_registration: Some(true),
                        line_folding_only: Some(false),
                        range_limit: None,
                        folding_range: Some(FoldingRangeCapability { collapsed_text: Some(true) }),
                        folding_range_kind: Some(FoldingRangeKindCapability {
                            value_set: Some(vec![
                                FoldingRangeKind::Comment,
                                FoldingRangeKind::Region,
                                FoldingRangeKind::Imports,
                            ]),
                        }),
                    }),
                    ..TextDocumentClientCapabilities::default()
                }),
                experimental: Some(json!({
                    "serverStatusNotification": true,
                    "localDocs": true,
                })),
                window: Some(WindowClientCapabilities {
                    work_done_progress: Some(true),
                    show_message: Some(ShowMessageRequestClientCapabilities {
                        message_action_item: Some(MessageActionItemCapabilities {
                            additional_properties_support: Some(true),
                        }),
                    }),
                    show_document: Some(ShowDocumentClientCapabilities { support: true }),
                }),
            },
            trace: None,
            workspace_folders: Some(workspace_folders),
            client_info: Some(ClientInfo { name: "ed".to_owned(), version: None }),
            locale: None,
            ..InitializeParams::default()
        }
    }

    /// `options` is owned because it goes directly into [`InitializeParams`].
    pub fn initialize(
        mut self,
        params: InitializeParams,
        configuration: Arc<DidChangeConfigurationParams>,
        timeout: Duration,
        cx: &App,
    ) -> Task<Result<Arc<Self>, Exception>> {
        cx.background_spawn(async move {
            let response =
                self.request::<request::Initialize>(params, timeout).await.into_response().map_err(|error| {
                    exception!(source = error, "initializing server {}, id {}", self.name(), self.server_id())
                })?;
            if let Some(info) = response.server_info {
                self.version = info.version.map(SharedString::from);
                self.process_name = info.name.into();
            }
            self.capabilities = RwLock::new(response.capabilities);
            self.configuration = configuration;

            self.notify::<notification::Initialized>(InitializedParams {})?;
            Ok(Arc::new(self))
        })
    }

    /// Sends a shutdown request to the language server process and prepares the [`LanguageServer`] to be dropped.
    pub fn shutdown(&self) -> Option<impl 'static + Send + Future<Output = Option<()>> + use<>> {
        let tasks = self.io_tasks.lock().take()?;

        let response_handlers = Arc::clone(&self.response_handlers);
        let next_id = AtomicI32::new(self.next_id.load(SeqCst));
        let outbound_tx = self.outbound_tx.clone();
        let executor = self.executor.clone();
        let output_done = self.output_done_rx.lock().take().expect("output task is only awaited once");
        let shutdown_request = Self::request_internal::<request::Shutdown>(
            &next_id,
            &response_handlers,
            &outbound_tx,
            &executor,
            SERVER_SHUTDOWN_TIMEOUT,
            (),
        );

        let server = Arc::clone(&self.server);
        let name = self.name.clone();
        let server_id = self.server_id;
        let mut timer = self.executor.timer(SERVER_SHUTDOWN_TIMEOUT).fuse();
        Some(async move {
            log::debug!("language server shutdown started");

            let shutdown_timed_out = select! {
                request_result = shutdown_request.fuse() => {
                    match request_result {
                        ConnectionResult::Timeout => {
                            log::warn!("timeout waiting for language server {name} (id {server_id}) to shutdown");
                        },
                        ConnectionResult::ConnectionReset => {
                            log::warn!("language server {name} (id {server_id}) closed the shutdown request connection");
                        },
                        ConnectionResult::Result(Err(e)) => {
                            log::error!("Shutdown request failure, server {name} (id {server_id}): {e:#}");
                        },
                        ConnectionResult::Result(Ok(())) => {}
                    }
                    false
                }

                () = timer => {
                    log::info!("timeout waiting for language server {name} (id {server_id}) to shutdown");
                    true
                },
            };

            response_handlers.lock().take();
            Self::notify_internal::<notification::Exit>(&outbound_tx, ()).ok();
            outbound_tx.close();
            if !shutdown_timed_out {
                select! {
                    _ = output_done.fuse() => {},
                    () = timer => {
                        log::info!("timeout draining output for language server {name} (id {server_id}) during shutdown");
                    },
                }
            }
            drop(tasks);
            if let Some(mut child) = server.lock().take()
                && let Err(error) = child.kill()
            {
                log::warn!("failed to kill language server {name} (id {server_id}): {error:#}");
            }
            log::debug!("language server shutdown finished");
            Some(())
        })
    }

    #[must_use]
    pub fn on_notification<T, F>(&self, f: F) -> Subscription
    where
        T: notification::Notification,
        F: 'static + Send + FnMut(T::Params, &mut AsyncApp),
    {
        self.on_custom_notification(T::METHOD, f)
    }

    #[must_use]
    pub fn on_request<T, F, Fut>(&self, f: F) -> Subscription
    where
        T: request::Request,
        T::Params: 'static + Send,
        F: 'static + FnMut(T::Params, &mut AsyncApp) -> Fut + Send,
        Fut: 'static + Future<Output = Result<T::Result, Exception>>,
    {
        self.on_custom_request(T::METHOD, f)
    }

    /// Registers a handler to inspect all language server process stdio.
    #[must_use]
    pub fn on_io<F>(&self, f: F) -> Subscription
    where
        F: 'static + Send + FnMut(IoKind, &str),
    {
        let id = self.next_id.fetch_add(1, SeqCst);
        self.io_handlers.lock().insert(id, Box::new(f));
        Subscription::Io { id, io_handlers: Some(Arc::downgrade(&self.io_handlers)) }
    }

    #[must_use]
    fn on_custom_notification<Params, F>(&self, method: &'static str, mut f: F) -> Subscription
    where
        F: 'static + FnMut(Params, &mut AsyncApp) + Send,
        Params: DeserializeOwned + 'static,
    {
        let prev_handler = self.notification_handlers.lock().insert(
            method,
            Box::new(move |_, params, cx| match deserialize_params(params) {
                Ok(params) => f(params, cx),
                Err(error) => log::error!("{error:#}"),
            }),
        );
        assert!(prev_handler.is_none(), "registered multiple handlers for the same LSP method");
        Subscription::Notification { method, notification_handlers: Some(Arc::downgrade(&self.notification_handlers)) }
    }

    #[must_use]
    fn on_custom_request<Params, Res, Fut, F>(&self, method: &'static str, mut f: F) -> Subscription
    where
        F: 'static + FnMut(Params, &mut AsyncApp) -> Fut + Send,
        Fut: 'static + Future<Output = Result<Res, Exception>>,
        Params: DeserializeOwned + Send + 'static,
        Res: Serialize,
    {
        let outbound_tx = self.outbound_tx.clone();
        let pending_respond_tasks = Arc::clone(&self.pending_respond_tasks);
        let prev_handler = self.notification_handlers.lock().insert(
            method,
            Box::new(move |id, params, cx| {
                if let Some(id) = id {
                    match deserialize_params(params) {
                        Ok(params) => {
                            let response = f(params, cx);
                            let task = cx.foreground_executor().spawn({
                                let outbound_tx = outbound_tx.clone();
                                let pending_respond_tasks = Arc::clone(&pending_respond_tasks);
                                let id = id.clone();
                                async move {
                                    let response = match response.await {
                                        Ok(result) => Response {
                                            jsonrpc: JSON_RPC_VERSION,
                                            id: id.clone(),
                                            value: LspResult::Ok(Some(result)),
                                        },
                                        Err(error) => Response {
                                            jsonrpc: JSON_RPC_VERSION,
                                            id: id.clone(),
                                            value: LspResult::Error(Some(ResponseError::new(
                                                ResponseErrorCode::RequestFailed,
                                                error.message,
                                            ))),
                                        },
                                    };
                                    match serde_json::to_string(&response) {
                                        Ok(response) => {
                                            outbound_tx.try_send(OutboundMessage::Serialized(response)).ok();
                                        }
                                        Err(error) => log::error!("{error:#}"),
                                    }
                                    pending_respond_tasks.lock().remove(&id);
                                }
                            });
                            pending_respond_tasks.lock().insert(id, task);
                        }

                        Err(error) => {
                            log::error!("error deserializing {method} request: {error:?}");
                            let response = AnyResponse {
                                jsonrpc: JSON_RPC_VERSION,
                                id,
                                result: None,
                                error: Some(ResponseError::new(ResponseErrorCode::ParseError, error.to_string())),
                            };
                            match serde_json::to_string(&response) {
                                Ok(response) => {
                                    outbound_tx.try_send(OutboundMessage::Serialized(response)).ok();
                                }
                                Err(error) => log::error!("{error:#}"),
                            }
                        }
                    }
                }
            }),
        );
        assert!(prev_handler.is_none(), "registered multiple handlers for the same LSP method");
        Subscription::Notification { method, notification_handlers: Some(Arc::downgrade(&self.notification_handlers)) }
    }

    /// Get the name of the running language server.
    pub fn name(&self) -> LanguageServerName {
        self.name.clone()
    }

    /// Get the version of the running language server.
    pub fn version(&self) -> Option<SharedString> {
        self.version.clone()
    }

    /// Get the readable version of the running language server.
    pub fn readable_version(&self) -> Option<SharedString> {
        match self.name().as_ref() {
            "gopls" => {
                // Gopls reports a JSON object as its version string; the semver is its `Version` field.
                self.version
                    .as_ref()
                    .and_then(|obj| {
                        #[derive(Deserialize)]
                        struct GoplsVersion<'a> {
                            #[serde(rename = "Version")]
                            version: &'a str,
                        }
                        let parsed: GoplsVersion = serde_json::from_str(obj.as_str()).ok()?;
                        Some(parsed.version.trim_start_matches('v').to_owned().into())
                    })
                    .or_else(|| self.version.clone())
            }
            _ => self.version.clone(),
        }
    }

    /// Get the reported capabilities of the running language server.
    pub fn capabilities(&self) -> ServerCapabilities {
        self.capabilities.read().clone()
    }

    /// Update the capabilities of the running language server.
    pub fn update_capabilities(&self, update: impl FnOnce(&mut ServerCapabilities)) {
        update(self.capabilities.write().deref_mut());
    }

    /// Get the individual configuration settings for the running language server.
    pub fn configuration(&self) -> &Value {
        &self.configuration.settings
    }

    /// Get the ID of the running language server.
    pub const fn server_id(&self) -> LanguageServerId {
        self.server_id
    }

    /// Get the process ID of the running language server, if available.
    pub fn process_id(&self) -> Option<u32> {
        self.server.lock().as_ref().map(Child::id)
    }

    /// Get the binary information of the running language server.
    pub const fn binary(&self) -> &LanguageServerBinary {
        &self.binary
    }

    pub fn request<T: request::Request>(
        &self,
        params: T::Params,
        request_timeout: Duration,
    ) -> impl LspRequestFuture<T::Result> + use<T>
    where
        T::Result: 'static + Send,
    {
        Self::request_internal::<T>(
            &self.next_id,
            &self.response_handlers,
            &self.outbound_tx,
            &self.executor,
            request_timeout,
            params,
        )
    }

    fn request_internal_with_timer<T, U>(
        next_id: &AtomicI32,
        response_handlers: &Arc<Mutex<Option<FxHashMap<RequestId, ResponseHandler>>>>,
        outbound_tx: &async_channel::Sender<OutboundMessage>,
        executor: &BackgroundExecutor,
        timer: U,
        params: T::Params,
    ) -> impl LspRequestFuture<T::Result> + use<T, U>
    where
        T::Result: 'static + Send,
        T: request::Request,
        U: Future<Output = String>,
    {
        let id = next_id.fetch_add(1, SeqCst);
        let message = serde_json::to_string(&Request {
            jsonrpc: JSON_RPC_VERSION,
            id: RequestId::Int(id),
            method: T::METHOD,
            params,
        })
        .expect("LSP message should be serializable to JSON");

        let (tx, rx) = oneshot::channel();
        let handle_response = response_handlers
            .lock()
            .as_mut()
            .ok_or_else(|| exception!("server shut down"))
            .map(|handlers| {
                let executor = executor.clone();
                handlers.insert(
                    RequestId::Int(id),
                    Box::new(move |result| {
                        executor
                            .spawn(async move {
                                let response = match result {
                                    Ok(response) => match deserialize_result(&response) {
                                        Ok(deserialized) => Ok(deserialized),
                                        Err(error) => {
                                            log::error!("failed to deserialize response from language server: {error:#}. response from language server: {response:?}");
                                            Err(exception!(source = error, "failed to deserialize response").into())
                                        }
                                    }
                                    Err(error) => Err(error.into_exception()),
                                };
                                tx.send(response).ok();
                            })
                    }),
                );
            });

        let send = outbound_tx
            .try_send(OutboundMessage::Serialized(message))
            .map_err(|error| exception!(source = error, "failed to write to language server's stdin"));

        let response_handlers = Arc::clone(response_handlers);
        let outbound_tx = outbound_tx.downgrade();
        let started = Instant::now();
        LspRequest::new(id, async move {
            if let Err(e) = handle_response {
                return ConnectionResult::Result(Err(e.into()));
            }
            if let Err(e) = send {
                return ConnectionResult::Result(Err(e.into()));
            }

            let cancel_on_drop = gpui::defer(move || {
                if let Some(outbound_tx) = outbound_tx.upgrade() {
                    Self::notify_internal::<notification::Cancel>(
                        &outbound_tx,
                        CancelParams { id: NumberOrString::Number(id) },
                    )
                    .ok();
                }
            });

            let method = T::METHOD;
            select! {
                response = rx.fuse() => {
                    let elapsed = started.elapsed();
                    log::trace!("Took {elapsed:?} to receive response to {method:?} id {id}");
                    cancel_on_drop.abort();
                    if let Ok(response_result) = response { ConnectionResult::Result(response_result) } else {
                        log::error!("Server reset connection for a request {method:?} id {id}");
                        ConnectionResult::ConnectionReset
                    }
                }

                message = timer.fuse() => {
                    log::error!("Cancelled LSP request task for {method:?} id {id} {message}");
                    match response_handlers
                        .lock()
                        .as_mut()
                        .ok_or_else(|| exception!("server shut down")) {
                            Ok(handlers) => {
                                handlers.remove(&RequestId::Int(id));
                                ConnectionResult::Timeout
                            }
                            Err(e) => ConnectionResult::Result(Err(e.into())),
                        }
                }
            }
        })
    }

    fn request_internal<T>(
        next_id: &AtomicI32,
        response_handlers: &Arc<Mutex<Option<FxHashMap<RequestId, ResponseHandler>>>>,
        outbound_tx: &async_channel::Sender<OutboundMessage>,
        executor: &BackgroundExecutor,
        request_timeout: Duration,
        params: T::Params,
    ) -> impl LspRequestFuture<T::Result> + use<T>
    where
        T::Result: 'static + Send,
        T: request::Request,
    {
        Self::request_internal_with_timer::<T, _>(
            next_id,
            response_handlers,
            outbound_tx,
            executor,
            Self::request_timeout_future(executor, request_timeout),
            params,
        )
    }

    /// Internal function to return a Future from a configured timeout duration.
    /// If the duration is zero or `Duration::MAX`, the returned future never completes.
    fn request_timeout_future(
        executor: &BackgroundExecutor,
        request_timeout: Duration,
    ) -> impl Future<Output = String> + use<> {
        if request_timeout == Duration::MAX || request_timeout == Duration::ZERO {
            return Either::Left(future::pending::<String>());
        }

        Either::Right(executor.timer(request_timeout).map(move |()| format!("which took over {request_timeout:?}")))
    }

    /// Obtain a request timer for the LSP.
    pub fn request_timer(&self, timeout: Duration) -> impl Future<Output = String> {
        Self::request_timeout_future(&self.executor, timeout)
    }

    pub fn notify<T: notification::Notification>(&self, params: T::Params) -> Result<(), Exception> {
        Self::notify_internal::<T>(&self.outbound_tx, params)
    }

    fn notify_internal<T: notification::Notification>(
        outbound_tx: &async_channel::Sender<OutboundMessage>,
        params: T::Params,
    ) -> Result<(), Exception> {
        let message = OutboundMessage::PendingSerialization(Box::new(move || {
            serde_json::to_string(&Notification { jsonrpc: JSON_RPC_VERSION, method: T::METHOD, params })
                .expect("notification serializes")
        }));

        outbound_tx.send_blocking(message)?;
        Ok(())
    }

    /// Add new workspace folder to the list.
    pub fn add_workspace_folder(&self, uri: Uri) {
        if self
            .capabilities()
            .workspace
            .and_then(|ws| {
                let folders = ws.workspace_folders?;
                folders.change_notifications.map(|caps| matches!(caps, OneOf::Left(false)))
            })
            .unwrap_or(true)
        {
            return;
        }

        let Some(workspace_folders) = self.workspace_folders.as_ref() else {
            return;
        };
        let is_new_folder = workspace_folders.lock().insert(uri.clone());
        if is_new_folder {
            let params = DidChangeWorkspaceFoldersParams {
                event: WorkspaceFoldersChangeEvent { added: vec![workspace_folder_for_uri(uri)], removed: vec![] },
            };
            self.notify::<DidChangeWorkspaceFolders>(params).ok();
        }
    }

    /// Remove existing workspace folder from the list.
    pub fn remove_workspace_folder(&self, uri: Uri) {
        if self
            .capabilities()
            .workspace
            .and_then(|ws| {
                let folders = ws.workspace_folders?;
                folders.change_notifications.map(|caps| !matches!(caps, OneOf::Left(false)))
            })
            .unwrap_or(true)
        {
            return;
        }
        let Some(workspace_folders) = self.workspace_folders.as_ref() else {
            return;
        };
        let was_removed = workspace_folders.lock().remove(&uri);
        if was_removed {
            let params = DidChangeWorkspaceFoldersParams {
                event: WorkspaceFoldersChangeEvent { added: vec![], removed: vec![workspace_folder_for_uri(uri)] },
            };
            self.notify::<DidChangeWorkspaceFolders>(params).ok();
        }
    }
    pub fn set_workspace_folders(&self, folders: BTreeSet<Uri>) {
        let Some(workspace_folders) = self.workspace_folders.as_ref() else {
            return;
        };
        let mut workspace_folders = workspace_folders.lock();

        let old_workspace_folders = mem::take(&mut *workspace_folders);
        let added: Vec<_> = folders.difference(&old_workspace_folders).cloned().map(workspace_folder_for_uri).collect();

        let removed: Vec<_> =
            old_workspace_folders.difference(&folders).cloned().map(workspace_folder_for_uri).collect();
        *workspace_folders = folders;
        let should_notify = !added.is_empty() || !removed.is_empty();
        if should_notify {
            drop(workspace_folders);
            let params = DidChangeWorkspaceFoldersParams { event: WorkspaceFoldersChangeEvent { added, removed } };
            self.notify::<DidChangeWorkspaceFolders>(params).ok();
        }
    }

    pub fn workspace_folders(&self) -> BTreeSet<Uri> {
        self.workspace_folders
            .as_ref()
            .map_or_else(|| BTreeSet::from_iter([self.root_uri.clone()]), |folders| folders.lock().clone())
    }

    pub fn register_buffer(&self, uri: Uri, language_id: String, version: i32, initial_text: String) {
        self.notify::<notification::DidOpenTextDocument>(DidOpenTextDocumentParams {
            text_document: TextDocumentItem::new(uri, language_id, version, initial_text),
        })
        .ok();
    }

    pub fn unregister_buffer(&self, uri: Uri) {
        self.notify::<notification::DidCloseTextDocument>(DidCloseTextDocumentParams {
            text_document: TextDocumentIdentifier::new(uri),
        })
        .ok();
    }
}

impl Drop for LanguageServer {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown() {
            self.executor.spawn(shutdown).detach();
        }
    }
}

impl Subscription {
    /// Detaching a subscription handle prevents it from unsubscribing on drop.
    pub fn detach(&mut self) {
        match self {
            Subscription::Notification { notification_handlers, .. } => *notification_handlers = None,
            Subscription::Io { io_handlers, .. } => *io_handlers = None,
        }
    }
}

impl Display for LanguageServerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl fmt::Debug for LanguageServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LanguageServer")
            .field("id", &self.server_id.0)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        match self {
            Subscription::Notification { method, notification_handlers } => {
                if let Some(handlers) = notification_handlers.as_ref().and_then(|h| h.upgrade()) {
                    handlers.lock().remove(method);
                }
            }
            Subscription::Io { id, io_handlers } => {
                if let Some(io_handlers) = io_handlers.as_ref().and_then(|h| h.upgrade()) {
                    io_handlers.lock().remove(id);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_semantic_token_modifiers_are_unique_and_cover_gopls() {
        let names: Vec<&str> = SEMANTIC_TOKEN_MODIFIERS.iter().map(SemanticTokenModifier::as_str).collect();
        for (ix, name) in names.iter().enumerate() {
            assert!(!names[..ix].contains(name), "{name} is declared twice");
        }
        // `go.toml` styles format strings by this modifier.
        assert!(names.contains(&"format"));
    }

    #[test]
    fn connection_result_into_response() {
        assert_eq!(ConnectionResult::Result(Ok(1)).into_response().unwrap(), 1);
        let message = |result: ConnectionResult<()>| match result.into_response() {
            Err(RequestException::Other(exception)) => exception.message,
            result => panic!("{result:?}"),
        };
        assert!(message(ConnectionResult::Timeout).contains("timed out"));
        assert!(message(ConnectionResult::ConnectionReset).contains("reset"));
    }

    #[test]
    fn response_error_into_exception_keeps_its_kind() {
        let error = |code: i64| ResponseError::new(code.into(), "message").into_exception();
        // method not found, invalid params
        assert!(matches!(error(-32601), RequestException::Other(_)));
        assert!(matches!(error(-32602), RequestException::Other(_)));
        assert!(matches!(error(SERVER_CANCELLED), RequestException::Retrigger(_)));
        assert!(matches!(error(CONTENT_MODIFIED), RequestException::Denied(_)));
        // terraform-ls "no reference origin found", internal error
        assert!(matches!(error(-32098), RequestException::Failed(_)));
        assert!(matches!(error(-32603), RequestException::Failed(_)));
        assert_eq!(Exception::from(error(REQUEST_FAILED)).message, "message");
    }

    #[test]
    fn request_exception_map_keeps_the_variant() {
        let wrap = |error: RequestException| error.map(|error| exception!(source = error, "context"));
        assert!(matches!(wrap(RequestException::Retrigger(exception!("a"))), RequestException::Retrigger(_)));
        assert!(matches!(wrap(RequestException::Denied(exception!("a"))), RequestException::Denied(_)));
        assert!(matches!(wrap(RequestException::Failed(exception!("a"))), RequestException::Failed(_)));
        let other = wrap(RequestException::from(exception!("a")));
        assert!(matches!(other, RequestException::Other(_)));
        let exception = Exception::from(other);
        assert_eq!(exception.message, "context");
        assert_eq!(exception.source.unwrap().message, "a");
    }

    #[test]
    fn protocol_errors_are_the_json_rpc_request_rejections() {
        for code in [-32700, -32600, -32601, -32602] {
            assert!(ResponseError::new(code.into(), "").is_protocol_error(), "{code}");
        }
        // internal error, server-defined, request failed, server cancelled, content modified
        for code in [-32603, -32098, -32803, -32802, -32801] {
            assert!(!ResponseError::new(code.into(), "").is_protocol_error(), "{code}");
        }
    }
}
