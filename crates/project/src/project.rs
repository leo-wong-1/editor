use std::env;
use std::fmt;
use std::fmt::Debug;
use std::fmt::Formatter;
use std::hash::Hash;
use std::hash::Hasher;
use std::path::Component;

mod biome;
mod buffer_store;
mod color_extractor;
pub mod git_store;
pub mod image_store;
pub mod library;
pub mod lsp_store;
mod manifest_tree;
mod project_search;
pub mod project_settings;
mod runnables;
pub mod search;
mod terminals;
pub mod worktree_store;

mod environment;
use buffer_diff::BufferDiff;
pub use environment::ProjectEnvironmentEvent;
use git_store::Repository;
use git_store::RepositoryId;
pub mod search_history;

use std::borrow::Cow;
use std::ops::Range;
use std::path::Path;
use std::path::PathBuf;
use std::str;
use std::sync::Arc;

use ::git::blame::Blame;
use ::git::status::FileStatus;
use anyhow::Context as _;
use anyhow::Result;
use anyhow::anyhow;
use buffer_store::BufferStore;
use buffer_store::BufferStoreEvent;
pub use buffer_store::ProjectTransaction;
pub use environment::ProjectEnvironment;
use fs::Fs;
pub use fs::TrashId;
use futures::StreamExt as _;
use futures::future::try_join_all;
pub use git_store::ConflictRegion;
pub use git_store::ConflictSet;
pub use git_store::ConflictSetSnapshot;
pub use git_store::ConflictSetUpdate;
pub use git_store::git_traversal::ChildEntriesGitIter;
pub use git_store::git_traversal::GitEntry;
pub use git_store::git_traversal::GitEntryRef;
pub use git_store::git_traversal::GitTraversal;
pub use git_store::linked_worktree_short_name;
use gpui::App;
use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::Hsla;
use gpui::Task;
use gpui::TaskExt as _;
use gpui::WeakEntity;
use gpui::Window;
use gpui_shared_string::SharedString;
pub use image_store::ImageItem;
use image_store::ImageItemEvent;
pub(crate) use image_store::ImageStore;
use image_store::ImageStoreEvent;
use language::Buffer;
use language::BufferEvent;
use language::DiskState;
use language::Language;
use language::LanguageRegistry;
use language::Location;
use language::WorktreeId;
use language::language_settings::InlayHintKind;
use language_core::CodeLabel;
use lsp::LanguageServerId;
use lsp::LanguageServerName;
use lsp::LanguageServerSelector;
use lsp_store::CompletionDocumentation;
pub use lsp_store::DiagnosticSummary;
pub use lsp_store::InvalidationStrategy;
pub use lsp_store::LanguageServerLogType;
pub use lsp_store::LanguageServerProgress;
pub use lsp_store::LanguageServerPromptRequest;
pub use lsp_store::LanguageServerShowDocumentRequest;
pub use lsp_store::LanguageServerStatus;
pub use lsp_store::LanguageServerToQuery;
use lsp_store::LspFormatTarget;
pub use lsp_store::LspStore;
pub use lsp_store::LspStoreEvent;
use lsp_store::OpenLspBufferHandle;
pub use lsp_store::ProgressToken;
use lsp_store::lsp_command::GetDocumentHighlights;
use lsp_store::lsp_command::GetDocumentSymbols;
use lsp_store::lsp_command::InlayHints;
use lsp_store::lsp_command::LspCommand;
use lsp_store::lsp_command::PerformRename;
use lsp_store::lsp_command::PrepareRename;
use lsp_store::lsp_command::make_lsp_text_document_position;
use lsp_store::lsp_command::make_text_document_identifier;
use lsp_types::CodeActionKind;
use lsp_types::CompletionContext;
use lsp_types::CompletionItemKind;
use lsp_types::DocumentHighlightKind;
use lsp_types::InsertTextMode;
use lsp_types::request::Request;
pub use manifest_tree::ManifestProvidersStore;
pub(crate) use manifest_tree::ManifestTree;
use path::rel_path::RelPath;
pub use project_search::Search;
pub use project_search::SearchResults;
use rope::PointUtf16;
use rope::Rope;
use rope::Unclipped;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use search::SearchInputKind;
use search::SearchQuery;
use search::SearchResult;
use search_history::SearchHistory;
use snippet::Snippet;
use terminals::Terminals;
use text::Anchor;
use text::BufferId;
use text::ToOffset;
use text::ToPointUtf16;
use text::Transaction;
use util::paths::SanitizedPath;
use worktree::CreatedEntry;
use worktree::Entry;
use worktree::File;
use worktree::ProjectEntryId;
use worktree::Snapshot;
use worktree::Traversal;
use worktree::UpdatedEntriesSet;
use worktree::Worktree;
pub(crate) use worktree_store::WorktreePaths;
use worktree_store::WorktreeStore;
use worktree_store::WorktreeStoreEvent;
pub use worktree_store::repo_identity_path;

use crate::git_store::GitStore;
use crate::lsp_store::SymbolLocation;
use crate::project_search::SearchResultsHandle;
use crate::worktree_store::WorktreeIdCounter;
const MAX_PROJECT_SEARCH_HISTORY_SIZE: usize = 500;

pub trait ProjectItem: 'static {
    fn try_open(project: &Entity<Project>, path: &ProjectPath, cx: &mut App) -> Option<Task<Result<Entity<Self>>>>
    where
        Self: Sized;
    fn entry_id(&self, cx: &App) -> Option<ProjectEntryId>;
    fn project_path(&self, cx: &App) -> Option<ProjectPath>;
    fn is_dirty(&self) -> bool;
}

/// Semantics-aware entity that is relevant to one or more [`Worktree`] with the files.
/// `Project` coordinates tasks, language servers, and local or remote worktrees.
/// Maps [`Worktree`] entries with its own logic using [`ProjectEntryId`] and [`ProjectPath`] structs.
///
/// Projects are local or use an explicit remote server connection.
pub struct Project {
    active_entry: Option<ProjectEntryId>,
    /// The active path whose entry its worktree hasn't listed yet (e.g. a just-opened
    /// remote library); it becomes the active entry once a worktree update lists it.
    pending_active_path: Option<ProjectPath>,

    languages: Arc<LanguageRegistry>,

    fs: Arc<Fs>,
    git_store: Entity<GitStore>,

    worktree_store: Entity<WorktreeStore>,
    buffer_store: Entity<BufferStore>,

    image_store: Entity<ImageStore>,
    lsp_store: Entity<LspStore>,
    _subscriptions: Vec<gpui::Subscription>,
    buffers_needing_diff: FxHashSet<WeakEntity<Buffer>>,
    terminals: Terminals,
    search_history: SearchHistory,
    search_included_history: SearchHistory,
    search_excluded_history: SearchHistory,
    environment: Entity<ProjectEnvironment>,
}

/// A link to display in a toast notification, useful to point to documentation.
#[derive(PartialEq, Eq, Debug, Clone)]
pub struct ToastLink {
    pub label: &'static str,
    pub url: &'static str,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    LanguageServerAdded(LanguageServerId, LanguageServerName, Option<WorktreeId>),
    LanguageServerRemoved(LanguageServerId),
    LanguageServerLog(LanguageServerId, LanguageServerLogType, String),
    // [`lsp_types::notification::DidOpenTextDocument`] was sent to this server using the buffer data.
    // ed's buffer-related data is updated accordingly.
    LanguageServerBufferRegistered {
        server_id: LanguageServerId,
        buffer_id: BufferId,
        buffer_abs_path: PathBuf,
        name: Option<LanguageServerName>,
    },
    Toast {
        notification_id: SharedString,
        message: String,
        /// Optional link to display as a button in the toast.
        link: Option<ToastLink>,
    },
    HideToast {
        notification_id: SharedString,
    },
    LanguageServerPrompt(LanguageServerPromptRequest),
    LanguageServerShowDocument(LanguageServerShowDocumentRequest),
    LanguageNotFound(Entity<Buffer>),
    ActiveEntryChanged(Option<ProjectEntryId>),
    ActivateProjectPanel,
    WorktreeAdded(WorktreeId),
    WorktreeOrderChanged,
    WorktreeRemoved(WorktreeId),
    WorktreeUpdatedEntries(WorktreeId, UpdatedEntriesSet),
    DiskBasedDiagnosticsStarted {
        language_server_id: LanguageServerId,
    },
    DiskBasedDiagnosticsFinished {
        language_server_id: LanguageServerId,
    },
    DiagnosticsUpdated {
        paths: Vec<ProjectPath>,
        language_server_id: LanguageServerId,
    },
    Closed,
    DeletedEntry(WorktreeId, ProjectEntryId),
    RefreshInlayHints {
        server_id: LanguageServerId,
    },
    RefreshSemanticTokens {
        server_id: LanguageServerId,
    },
    RefreshCodeLens {
        server_id: Option<LanguageServerId>,
    },
    RefreshDocumentColors {
        server_id: Option<LanguageServerId>,
    },
    RefreshDocumentLinks {
        server_id: Option<LanguageServerId>,
    },
    RefreshDocumentHighlights {
        server_id: Option<LanguageServerId>,
    },
    RefreshFoldingRanges {
        server_id: Option<LanguageServerId>,
    },
    RefreshDocumentSymbols {
        server_id: Option<LanguageServerId>,
    },
    RevealInProjectPanel(ProjectEntryId),
    SnippetEdit(BufferId, Vec<(Anchor, Snippet)>),
    TriggerRename(BufferId),
    ExpandedAllForEntry(WorktreeId, ProjectEntryId),
    EntryRenamed {
        transaction: ProjectTransaction,
        new_project_path: ProjectPath,
        old_abs_path: PathBuf,
        new_abs_path: PathBuf,
    },
    WorkspaceEditApplied(ProjectTransaction),
}

#[derive(Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct ProjectPath {
    pub worktree_id: WorktreeId,
    pub path: Arc<RelPath>,
}

impl ProjectPath {
    pub fn from_file(value: &dyn language::File, cx: &App) -> Self {
        ProjectPath { worktree_id: value.worktree_id(cx), path: Arc::clone(value.path()) }
    }

    pub fn root_path(worktree_id: WorktreeId) -> Self {
        Self { worktree_id, path: RelPath::empty_arc() }
    }

    pub fn starts_with(&self, other: &ProjectPath) -> bool {
        self.worktree_id == other.worktree_id && self.path.starts_with(&other.path)
    }
}

#[derive(Debug, Default)]
pub enum PrepareRenameResponse {
    Success {
        range: Range<Anchor>,
        language_server_id: Option<LanguageServerId>,
    },
    OnlyUnpreparedRenameSupported,
    #[default]
    InvalidPosition,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InlayId {
    Hint(usize),
    Color(usize),
}

impl InlayId {
    pub const fn id(&self) -> usize {
        match self {
            Self::Hint(id) => *id,
            Self::Color(id) => *id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlayHint {
    pub position: Anchor,
    pub label: InlayHintLabel,
    pub kind: Option<InlayHintKind>,
    pub padding_left: bool,
    pub padding_right: bool,
    pub tooltip: Option<InlayHintTooltip>,
    pub text_edits: Option<InlayHintTextEdits>,
    pub resolve_state: ResolveState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlayHintTextEdits {
    pub edits: Vec<(Range<Anchor>, String)>,
    pub buffer_version: clock::Global,
}

/// The user's intent behind a given completion confirmation.
#[derive(PartialEq, Eq, Hash, Debug, Clone, Copy)]
pub enum CompletionIntent {
    /// The user intends to 'commit' this result, if possible.
    /// Completion confirmations should run side effects.
    ///
    /// For LSP completions, will respect the setting `completions.lsp_insert_mode`.
    Complete,
    /// Similar to [Self::Complete], but behaves like `lsp_insert_mode` is set to `insert`.
    CompleteWithInsert,
    /// Similar to [Self::Complete], but behaves like `lsp_insert_mode` is set to `replace`.
    CompleteWithReplace,
    /// The user intends to continue 'composing' this completion.
    /// Completion confirmations should not run side effects and
    /// let the user continue composing their action.
    Compose,
}

/// Describes a visual group for a completion item in the menu.
/// When the group changes between consecutive completions, the menu inserts a divider.
/// If a label is provided, a non-selectable header row is also rendered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionGroup {
    /// Identity of this group, used to detect transitions between consecutive items.
    key: SharedString,
    /// When set, a non-selectable header with this text is rendered below the divider.
    pub label: Option<SharedString>,
}

/// Similar to `CoreCompletion`, but with extra metadata attached.
#[derive(Clone)]
pub struct Completion {
    /// The range of text that will be replaced by this completion.
    pub replace_range: Range<Anchor>,
    /// The new text that will be inserted.
    pub new_text: String,
    /// A label for this completion that is shown in the menu.
    pub label: CodeLabel,
    /// The documentation for this completion.
    pub documentation: Option<CompletionDocumentation>,
    /// Completion data source which it was constructed from.
    pub source: CompletionSource,
    /// A path to an icon for this completion that is shown in the menu.
    pub icon_path: Option<SharedString>,
    /// An optional color to tint this completion's icon with in the menu.
    /// When `None`, the menu's default muted color is used.
    pub icon_color: Option<Hsla>,
    /// Text starting here and ending at the cursor will be used as the query for filtering this completion.
    ///
    /// If None, the start of the surrounding word is used.
    pub match_start: Option<Anchor>,
    /// Key used for de-duplicating snippets. If None, always considered unique.
    pub snippet_deduplication_key: Option<(usize, usize)>,
    /// Whether to adjust indentation (the default) or not.
    pub insert_text_mode: Option<InsertTextMode>,
    /// An optional callback to invoke when this completion is confirmed.
    /// Returns whether new completions should be retriggered after the current one.
    /// If `true` is returned, the editor will show a new completion menu after this completion is confirmed.
    /// if no confirmation is provided or `false` is returned, the completion will be committed.
    #[allow(clippy::type_complexity)]
    pub confirm: Option<Arc<dyn Send + Sync + Fn(CompletionIntent, &mut Window, &mut App) -> bool>>,
    /// An optional group for this completion. When the group changes between consecutive
    /// items, the completion menu inserts a divider. If the group also carries a label,
    /// a non-selectable header row is rendered below the divider.
    pub group: Option<CompletionGroup>,
}

#[derive(Debug, Clone)]
pub enum CompletionSource {
    Lsp {
        /// The alternate `insert` range, if provided by the LSP server.
        insert_range: Option<Range<Anchor>>,
        /// The id of the language server that produced this completion.
        server_id: LanguageServerId,
        /// The raw completion provided by the language server.
        lsp_completion: Box<lsp_types::CompletionItem>,
        /// A set of defaults for this completion item.
        lsp_defaults: Option<Arc<lsp_types::CompletionListItemDefaults>>,
        /// Whether this completion has been resolved, to ensure it happens once per completion.
        resolved: bool,
    },
    Custom,
    BufferWord {
        word_range: Range<Anchor>,
        resolved: bool,
    },
}

impl CompletionSource {
    const fn server_id(&self) -> Option<LanguageServerId> {
        if let CompletionSource::Lsp { server_id, .. } = self { Some(*server_id) } else { None }
    }

    fn filter_text(&self) -> Option<&str> {
        if let Self::Lsp { lsp_completion, .. } = self {
            Some(lsp_completion.filter_text.as_deref().unwrap_or(lsp_completion.label.as_str()))
        } else {
            None
        }
    }

    pub fn lsp_completion(&self, apply_defaults: bool) -> Option<Cow<'_, lsp_types::CompletionItem>> {
        if let Self::Lsp { lsp_completion, lsp_defaults, .. } = self {
            if apply_defaults && let Some(lsp_defaults) = lsp_defaults {
                let mut completion_with_defaults = *lsp_completion.clone();
                let default_commit_characters = lsp_defaults.commit_characters.as_ref();
                let default_edit_range = lsp_defaults.edit_range.as_ref();
                let default_insert_text_format = lsp_defaults.insert_text_format.as_ref();
                let default_insert_text_mode = lsp_defaults.insert_text_mode.as_ref();

                if default_commit_characters.is_some()
                    || default_edit_range.is_some()
                    || default_insert_text_format.is_some()
                    || default_insert_text_mode.is_some()
                {
                    if completion_with_defaults.commit_characters.is_none() && default_commit_characters.is_some() {
                        completion_with_defaults.commit_characters = default_commit_characters.cloned();
                    }
                    if completion_with_defaults.text_edit.is_none() {
                        match default_edit_range {
                            Some(lsp_types::CompletionListItemDefaultsEditRange::Range(range)) => {
                                completion_with_defaults.text_edit =
                                    Some(lsp_types::CompletionTextEdit::Edit(lsp_types::TextEdit {
                                        range: *range,
                                        new_text: completion_with_defaults.label.clone(),
                                    }));
                            }
                            Some(lsp_types::CompletionListItemDefaultsEditRange::InsertAndReplace {
                                insert,
                                replace,
                            }) => {
                                completion_with_defaults.text_edit = Some(
                                    lsp_types::CompletionTextEdit::InsertAndReplace(lsp_types::InsertReplaceEdit {
                                        new_text: completion_with_defaults.label.clone(),
                                        insert: *insert,
                                        replace: *replace,
                                    }),
                                );
                            }
                            None => {}
                        }
                    }
                    if completion_with_defaults.insert_text_format.is_none() && default_insert_text_format.is_some() {
                        completion_with_defaults.insert_text_format = default_insert_text_format.copied();
                    }
                    if completion_with_defaults.insert_text_mode.is_none() && default_insert_text_mode.is_some() {
                        completion_with_defaults.insert_text_mode = default_insert_text_mode.copied();
                    }
                }
                return Some(Cow::Owned(completion_with_defaults));
            }
            Some(Cow::Borrowed(lsp_completion))
        } else {
            None
        }
    }
}

impl Debug for Completion {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Completion")
            .field("replace_range", &self.replace_range)
            .field("new_text", &self.new_text)
            .field("label", &self.label)
            .field("documentation", &self.documentation)
            .field("source", &self.source)
            .finish()
    }
}

/// Response from a source of completions.
pub struct CompletionResponse {
    pub completions: Vec<Completion>,
    pub display_options: CompletionDisplayOptions,
    /// When false, indicates that the list is complete and does not need to be re-queried if it
    /// can be filtered instead.
    pub is_incomplete: bool,
}

#[derive(Default)]
pub struct CompletionDisplayOptions {
    pub dynamic_width: bool,
}

impl CompletionDisplayOptions {
    pub const fn merge(&mut self, other: &CompletionDisplayOptions) {
        self.dynamic_width = self.dynamic_width && other.dynamic_width;
    }
}

/// Response from language server completion request.
#[derive(Clone, Debug, Default)]
pub(crate) struct CoreCompletionResponse {
    completions: Vec<CoreCompletion>,
    /// When false, indicates that the list is complete and does not need to be re-queried if it
    /// can be filtered instead.
    is_incomplete: bool,
}

/// A generic completion that can come from different sources.
#[derive(Clone, Debug)]
pub(crate) struct CoreCompletion {
    replace_range: Range<Anchor>,
    new_text: String,
    source: CompletionSource,
}

/// A code action provided by a language server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeAction {
    /// The id of the language server that produced this code action.
    pub server_id: LanguageServerId,
    /// The range of the buffer where this code action is applicable.
    pub range: Range<Anchor>,
    /// The raw code action provided by the language server.
    /// Can be either an action or a command.
    pub lsp_action: LspAction,
    /// Whether the action needs to be resolved using the language server.
    pub resolved: bool,
}

/// An action sent back by a language server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LspAction {
    /// An action with the full data, may have a command or may not.
    /// May require resolving.
    Action(Box<lsp_types::CodeAction>),
    /// A command data to run as an action.
    Command(lsp_types::Command),
    /// A code lens data to run as an action.
    CodeLens(lsp_types::CodeLens),
}

impl LspAction {
    pub fn title(&self) -> &str {
        match self {
            Self::Action(action) => &action.title,
            Self::Command(command) => &command.title,
            Self::CodeLens(lens) => lens.command.as_ref().map_or("Unknown command", |command| command.title.as_str()),
        }
    }

    fn action_kind(&self) -> Option<CodeActionKind> {
        match self {
            Self::Action(action) => action.kind.clone(),
            Self::Command(_) => Some(CodeActionKind::new("command")),
            Self::CodeLens(_) => Some(CodeActionKind::new("code lens")),
        }
    }

    fn edit(&self) -> Option<&lsp_types::WorkspaceEdit> {
        match self {
            Self::Action(action) => action.edit.as_ref(),
            Self::Command(_) => None,
            Self::CodeLens(_) => None,
        }
    }

    pub fn command(&self) -> Option<&lsp_types::Command> {
        match self {
            Self::Action(action) => action.command.as_ref(),
            Self::Command(command) => Some(command),
            Self::CodeLens(lens) => lens.command.as_ref(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveState {
    Resolved,
    CanResolve(LanguageServerId, Option<lsp_types::LSPAny>),
    Resolving,
}
impl InlayHint {
    pub fn text(&self) -> Rope {
        match &self.label {
            InlayHintLabel::String(s) => Rope::from(s),
            InlayHintLabel::LabelParts(parts) => parts.iter().map(|part| &*part.value).collect(),
        }
    }

    pub fn has_text_edits(&self) -> bool {
        self.text_edits.as_ref().is_some_and(|text_edits| !text_edits.edits.is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlayHintLabel {
    String(String),
    LabelParts(Vec<InlayHintLabelPart>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlayHintLabelPart {
    pub value: String,
    pub tooltip: Option<InlayHintLabelPartTooltip>,
    pub location: Option<(LanguageServerId, lsp_types::Location)>,
    pub command: Option<(LanguageServerId, lsp_types::Command)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlayHintTooltip {
    String(String),
    MarkupContent(MarkupContent),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlayHintLabelPartTooltip {
    String(String),
    MarkupContent(MarkupContent),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MarkupContent {
    pub kind: HoverBlockKind,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocationLink {
    pub origin: Option<Location>,
    pub target: Location,
}

#[derive(Debug)]
pub struct DocumentHighlight {
    pub range: Range<Anchor>,
    pub kind: DocumentHighlightKind,
}

#[derive(Clone, Debug)]
pub struct Symbol {
    pub language_server_name: LanguageServerName,
    pub source_worktree_id: WorktreeId,
    pub source_language_server_id: LanguageServerId,
    pub path: SymbolLocation,
    pub label: CodeLabel,
    pub name: String,
    pub kind: language_core::SymbolKind,
    pub range: Range<Unclipped<PointUtf16>>,
    pub container_name: Option<String>,
}

#[derive(Clone, Debug)]
pub struct DocumentSymbol {
    name: String,
    range: Range<Unclipped<PointUtf16>>,
    selection_range: Range<Unclipped<PointUtf16>>,
    children: Vec<DocumentSymbol>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HoverBlock {
    pub text: String,
    pub kind: HoverBlockKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HoverBlockKind {
    PlainText,
    Markdown,
    Code { language: String },
}

#[derive(Debug, Clone)]
pub struct Hover {
    pub contents: Vec<HoverBlock>,
    pub range: Option<Range<Anchor>>,
    pub language: Option<Arc<Language>>,
}

impl Hover {
    pub fn is_empty(&self) -> bool {
        self.contents.iter().all(|block| block.text.is_empty())
    }
}

#[derive(Debug, Clone)]
pub struct DirectoryItem {
    pub path: PathBuf,
    pub is_dir: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DocumentColor {
    pub lsp_range: lsp_types::Range,
    pub color: lsp_types::Color,
    resolved: bool,
    color_presentations: Vec<ColorPresentation>,
}

impl Eq for DocumentColor {}

impl Hash for DocumentColor {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.lsp_range.hash(state);
        gpui_util::canonical_float_bits(self.color.red).hash(state);
        gpui_util::canonical_float_bits(self.color.green).hash(state);
        gpui_util::canonical_float_bits(self.color.blue).hash(state);
        gpui_util::canonical_float_bits(self.color.alpha).hash(state);
        self.resolved.hash(state);
        self.color_presentations.hash(state);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ColorPresentation {
    label: SharedString,
    text_edit: Option<lsp_types::TextEdit>,
    additional_text_edits: Vec<lsp_types::TextEdit>,
}

impl Hash for ColorPresentation {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.label.hash(state);
        if let Some(ref edit) = self.text_edit {
            edit.range.hash(state);
            edit.new_text.hash(state);
        }
        self.additional_text_edits.len().hash(state);
        for edit in &self.additional_text_edits {
            edit.range.hash(state);
            edit.new_text.hash(state);
        }
    }
}

#[derive(Clone, Debug)]
pub struct DirectoryLister(pub Entity<Project>);

impl DirectoryLister {
    pub fn default_query(&self, cx: &mut App) -> String {
        let project = self.0.read(cx);
        project
            .visible_worktrees(cx)
            .next()
            .map(|worktree| worktree.read(cx).abs_path().to_string_lossy().into_owned())
            .or_else(|| env::home_dir().map(|dir| dir.to_string_lossy().into_owned()))
            .map_or_else(
                || "~/".to_owned(),
                |mut s| {
                    s.push('/');
                    s
                },
            )
    }

    pub fn list_directory(&self, path: String, cx: &mut App) -> Task<Result<Vec<DirectoryItem>>> {
        let fs = Arc::clone(self.0.read(cx).fs());
        cx.background_spawn(async move {
            let mut results = vec![];
            let expanded = util::paths::expand_tilde(&path);
            let query = Path::new(expanded.as_ref());
            let mut response = fs.read_dir(query).await?;
            while let Some(path) = response.next().await {
                let path = path?;
                if let Some(file_name) = path.file_name() {
                    results.push(DirectoryItem {
                        path: PathBuf::from(file_name.to_os_string()),
                        is_dir: fs.is_dir(&path).await,
                    });
                }
            }
            Ok(results)
        })
    }
}

/// An LSP diagnostics associated with a certain language server.
#[derive(Clone, Debug, Default)]
pub(crate) enum LspPullDiagnostics {
    #[default]
    Default,
    Response {
        /// The id of the language server that produced diagnostics.
        server_id: LanguageServerId,
        /// URI of the resource,.
        uri: lsp_types::Uri,
        /// The ID provided by the dynamic registration that produced diagnostics.
        registration_id: Option<SharedString>,
        /// The diagnostics produced by this language server.
        diagnostics: PulledDiagnostics,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum PulledDiagnostics {
    Unchanged {
        /// An ID the current pulled batch for this file.
        /// If given, can be used to query workspace diagnostics partially.
        result_id: SharedString,
    },
    Changed {
        result_id: Option<SharedString>,
        diagnostics: Vec<lsp_types::Diagnostic>,
    },
}

impl Project {
    pub fn local(languages: Arc<LanguageRegistry>, fs: Arc<Fs>, cx: &mut App) -> Entity<Self> {
        cx.new(|cx: &mut Context<Self>| {
            let worktree_store = cx.new(|cx| WorktreeStore::local(false, Arc::clone(&fs), WorktreeIdCounter::get(cx)));
            cx.subscribe(&worktree_store, Self::on_worktree_store_event).detach();

            let weak_self = cx.weak_entity();

            let environment = cx.new(ProjectEnvironment::new);
            let manifest_tree = ManifestTree::new(worktree_store.clone(), cx);

            let buffer_store = cx.new(|cx| BufferStore::local(worktree_store.clone(), cx));
            cx.subscribe(&buffer_store, Self::on_buffer_store_event).detach();

            let image_store = cx.new(|cx| ImageStore::local(worktree_store.clone(), cx));
            cx.subscribe(&image_store, Self::on_image_store_event).detach();

            let git_store = cx.new(|cx| {
                GitStore::local(&worktree_store, buffer_store.clone(), environment.clone(), Arc::clone(&fs), cx)
            });
            git_store.update(cx, |git_store, _| git_store.set_project(weak_self.clone()));

            let lsp_store = cx.new(|cx| {
                LspStore::new_local(
                    buffer_store.clone(),
                    worktree_store.clone(),
                    environment.clone(),
                    manifest_tree,
                    Arc::clone(&languages),
                    Arc::clone(&fs),
                    cx,
                )
            });

            cx.subscribe(&lsp_store, Self::on_lsp_store_event).detach();

            Self {
                worktree_store,
                buffer_store,
                image_store,
                lsp_store,

                git_store,

                _subscriptions: Vec::new(),
                active_entry: None,
                pending_active_path: None,
                languages,

                fs,

                buffers_needing_diff: FxHashSet::default(),
                terminals: Terminals { local_handles: Vec::new() },
                search_history: Self::new_search_history(),
                environment,

                search_included_history: Self::new_search_history(),
                search_excluded_history: Self::new_search_history(),
            }
        })
    }

    const fn new_search_history() -> SearchHistory {
        SearchHistory::new(Some(MAX_PROJECT_SEARCH_HISTORY_SIZE), search_history::QueryInsertionBehavior::AlwaysInsert)
    }

    #[inline]
    pub fn lsp_store(&self) -> Entity<LspStore> {
        self.lsp_store.clone()
    }

    #[inline]
    pub fn worktree_store(&self) -> Entity<WorktreeStore> {
        self.worktree_store.clone()
    }

    /// Returns a future that resolves when all visible worktrees have completed
    /// their initial scan.
    pub fn wait_for_initial_scan(&self, cx: &App) -> impl Future<Output = ()> + use<> {
        self.worktree_store.read(cx).wait_for_initial_scan()
    }

    #[inline]
    pub fn buffer_for_id(&self, buffer_id: BufferId, cx: &App) -> Option<Entity<Buffer>> {
        self.buffer_store.read(cx).get(buffer_id)
    }

    #[inline]
    pub const fn languages(&self) -> &Arc<LanguageRegistry> {
        &self.languages
    }

    #[inline]
    pub fn opened_buffers(&self, cx: &App) -> Vec<Entity<Buffer>> {
        self.buffer_store.read(cx).buffers().collect()
    }

    #[inline]
    pub const fn environment(&self) -> &Entity<ProjectEnvironment> {
        &self.environment
    }

    #[inline]
    pub fn peek_environment_error<'a>(&'a self, cx: &'a App) -> Option<&'a String> {
        self.environment.read(cx).peek_environment_error()
    }

    #[inline]
    pub fn pop_environment_error(&mut self, cx: &mut Context<Self>) {
        self.environment.update(cx, |environment, _| {
            environment.pop_environment_error();
        });
    }

    #[inline]
    pub const fn fs(&self) -> &Arc<Fs> {
        &self.fs
    }

    /// Reveals the given path in the system file manager.
    pub fn reveal_path(&self, path: &Path, cx: &mut Context<Self>) {
        cx.reveal_path(path);
    }

    #[inline]
    pub const fn search_history(&self, kind: SearchInputKind) -> &SearchHistory {
        match kind {
            SearchInputKind::Query => &self.search_history,
            SearchInputKind::Include => &self.search_included_history,
            SearchInputKind::Exclude => &self.search_excluded_history,
        }
    }

    #[inline]
    pub const fn search_history_mut(&mut self, kind: SearchInputKind) -> &mut SearchHistory {
        match kind {
            SearchInputKind::Query => &mut self.search_history,
            SearchInputKind::Include => &mut self.search_included_history,
            SearchInputKind::Exclude => &mut self.search_excluded_history,
        }
    }

    /// Collect all worktrees, including ones that don't appear in the project panel.
    #[inline]
    pub fn worktrees<'a>(&self, cx: &'a App) -> impl 'a + DoubleEndedIterator<Item = Entity<Worktree>> {
        self.worktree_store.read(cx).worktrees()
    }

    /// Collect all user-visible worktrees, the ones that appear in the project panel.
    #[inline]
    pub fn visible_worktrees<'a>(&'a self, cx: &'a App) -> impl 'a + DoubleEndedIterator<Item = Entity<Worktree>> {
        self.worktree_store.read(cx).visible_worktrees(cx)
    }

    /// Library worktrees shown in the project panel, sorted by library name.
    pub fn library_worktrees(&self, cx: &App) -> Vec<Entity<Worktree>> {
        let worktree_store = self.worktree_store.read(cx);
        let mut worktrees: Vec<Entity<Worktree>> =
            self.worktrees(cx).filter(|worktree| worktree_store.is_library_shown(worktree.read(cx).id())).collect();
        worktrees.sort_by_cached_key(|worktree| worktree.read(cx).library_name().cloned());
        worktrees
    }

    #[inline]
    pub fn worktree_for_id(&self, id: WorktreeId, cx: &App) -> Option<Entity<Worktree>> {
        self.worktree_store.read(cx).worktree_for_id(id, cx)
    }

    pub fn worktree_for_entry(&self, entry_id: ProjectEntryId, cx: &App) -> Option<Entity<Worktree>> {
        self.worktree_store.read(cx).worktree_for_entry(entry_id, cx)
    }

    #[inline]
    pub fn worktree_id_for_entry(&self, entry_id: ProjectEntryId, cx: &App) -> Option<WorktreeId> {
        self.worktree_for_entry(entry_id, cx).map(|worktree| worktree.read(cx).id())
    }

    /// Checks if the entry is the root of a worktree.
    #[inline]
    pub fn entry_is_worktree_root(&self, entry_id: ProjectEntryId, cx: &App) -> bool {
        self.worktree_for_entry(entry_id, cx)
            .is_some_and(|worktree| worktree.read(cx).root_entry().is_some_and(|e| e.id == entry_id))
    }

    #[inline]
    pub fn project_path_git_status(&self, project_path: &ProjectPath, cx: &App) -> Option<FileStatus> {
        self.git_store.read(cx).project_path_git_status(project_path, cx)
    }

    #[inline]
    pub fn visibility_for_paths(&self, paths: &[PathBuf], cx: &App) -> Option<bool> {
        paths.iter().map(|path| self.visibility_for_path(path, cx)).max().flatten()
    }

    /// Matches worktree roots and files inside worktrees, but not subdirectories.
    fn visibility_for_path(&self, path: &Path, cx: &App) -> Option<bool> {
        let path = SanitizedPath::new(path).as_path();
        self.worktrees(cx)
            .filter_map(|worktree| {
                let worktree = worktree.read(cx);
                let abs_path = worktree.abs_path();
                let relative_path =
                    path.strip_prefix(abs_path.as_ref()).ok().and_then(|path| RelPath::new(path).ok())?;
                // Don't exclude the worktree root itself, only actual subdirectories
                let is_subpath = !relative_path.is_empty();
                // Gitignored subtrees aren't scanned, so their contents don't
                // meaningfully belong to this project (e.g. nested checkouts
                // in an ignored directory). Treat such paths as not contained
                // so opening them behaves like opening an unrelated path.
                if is_subpath && worktree.is_path_ignored(&relative_path) {
                    return None;
                }
                let is_dir = worktree.entry_for_path(&relative_path).is_some_and(Entry::is_dir);
                let contains = !is_dir || !is_subpath;
                contains.then(|| worktree.is_visible())
            })
            .max()
    }

    pub fn visibility_for_subpaths(&self, paths: &[PathBuf], cx: &App) -> Option<bool> {
        paths.iter().map(|path| self.visibility_for_subpath(path, cx)).max().flatten()
    }

    fn visibility_for_subpath(&self, path: &Path, cx: &App) -> Option<bool> {
        let path = SanitizedPath::new(path).as_path();
        self.worktrees(cx)
            .filter_map(|worktree| {
                let worktree = worktree.read(cx);
                let abs_path = worktree.abs_path();
                let relative_path =
                    path.strip_prefix(abs_path.as_ref()).ok().and_then(|path| RelPath::new(path).ok())?;
                let is_subpath = !relative_path.is_empty() && !worktree.is_path_ignored(&relative_path);
                is_subpath.then(|| worktree.is_visible())
            })
            .max()
    }

    pub fn create_entry(
        &mut self,
        project_path: impl Into<ProjectPath>,
        is_directory: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<CreatedEntry>> {
        let project_path = project_path.into();
        let Some(worktree) = self.worktree_for_id(project_path.worktree_id, cx) else {
            return Task::ready(Err(anyhow!(format!("No worktree for path {project_path:?}"))));
        };
        if worktree.read(cx).library_name().is_some() {
            return Task::ready(Err(library_read_only_error()));
        }
        worktree.update(cx, |worktree, cx| worktree.create_entry(project_path.path, is_directory, None, cx))
    }

    pub fn is_library_worktree(&self, worktree_id: WorktreeId, cx: &App) -> bool {
        self.worktree_for_id(worktree_id, cx).is_some_and(|worktree| worktree.read(cx).library_name().is_some())
    }

    fn is_library_entry(&self, entry_id: ProjectEntryId, cx: &App) -> bool {
        self.worktree_for_entry(entry_id, cx).is_some_and(|worktree| worktree.read(cx).library_name().is_some())
    }

    #[inline]
    pub fn copy_entry(
        &mut self,
        entry_id: ProjectEntryId,
        new_project_path: ProjectPath,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<Entry>>> {
        if self.is_library_worktree(new_project_path.worktree_id, cx) {
            return Task::ready(Err(library_read_only_error()));
        }
        self.worktree_store.update(cx, |worktree_store, cx| worktree_store.copy_entry(entry_id, new_project_path, cx))
    }

    /// Renames the project entry with given `entry_id`.
    ///
    /// `new_path` is a relative path to worktree root.
    /// If root entry is renamed then its new root name is used instead.
    pub fn rename_entry(
        &mut self,
        entry_id: ProjectEntryId,
        new_path: ProjectPath,
        cx: &mut Context<Self>,
    ) -> Task<Result<CreatedEntry>> {
        if self.is_library_entry(entry_id, cx) || self.is_library_worktree(new_path.worktree_id, cx) {
            return Task::ready(Err(library_read_only_error()));
        }
        let worktree_store = self.worktree_store.clone();
        let Some((worktree, old_path, is_dir)) = worktree_store
            .read(cx)
            .worktree_and_entry_for_id(entry_id, cx)
            .map(|(worktree, entry)| (worktree, Arc::clone(&entry.path), entry.is_dir()))
        else {
            return Task::ready(Err(anyhow!(format!("No worktree for entry {entry_id:?}"))));
        };

        let worktree_id = worktree.read(cx).id();
        let is_root_entry = self.entry_is_worktree_root(entry_id, cx);

        let lsp_store = self.lsp_store().downgrade();
        cx.spawn(async move |project, cx| {
            let (old_abs_path, new_abs_path) = {
                let root_path = worktree.read_with(cx, |this, _| this.abs_path());
                let new_abs_path = if is_root_entry {
                    root_path.parent().expect("worktree root has a parent").join(new_path.path.as_std_path())
                } else {
                    root_path.join(new_path.path.as_std_path())
                };
                (root_path.join(old_path.as_std_path()), new_abs_path)
            };
            let transaction = LspStore::will_rename_entry(
                lsp_store.clone(),
                worktree_id,
                &old_abs_path,
                &new_abs_path,
                is_dir,
                cx.clone(),
            )
            .await;

            let entry = worktree_store
                .update(cx, |worktree_store, cx| worktree_store.rename_entry(entry_id, new_path.clone(), cx))
                .await?;

            project
                .update(cx, |_, cx| {
                    cx.emit(Event::EntryRenamed {
                        transaction,
                        new_project_path: new_path.clone(),
                        old_abs_path: old_abs_path.clone(),
                        new_abs_path: new_abs_path.clone(),
                    });
                })
                .ok();

            lsp_store
                .read_with(cx, |this, _| {
                    this.did_rename_entry(worktree_id, &old_abs_path, &new_abs_path, is_dir);
                })
                .ok();
            Ok(entry)
        })
    }

    #[inline]
    pub fn trash_file(&mut self, path: ProjectPath, cx: &mut Context<Self>) -> Option<Task<Result<TrashId>>> {
        let entry = self.entry_for_path(&path, cx)?;
        self.trash_entry(entry.id, cx)
    }

    #[inline]
    pub fn trash_entry(&mut self, entry_id: ProjectEntryId, cx: &mut Context<Self>) -> Option<Task<Result<TrashId>>> {
        let worktree = self.worktree_for_entry(entry_id, cx)?;
        if worktree.read(cx).library_name().is_some() {
            return Some(Task::ready(Err(library_read_only_error())));
        }
        cx.emit(Event::DeletedEntry(worktree.read(cx).id(), entry_id));
        worktree.update(cx, |worktree, cx| worktree.trash_entry(entry_id, cx))
    }

    #[inline]
    pub fn delete_entry(&mut self, entry_id: ProjectEntryId, cx: &mut Context<Self>) -> Option<Task<Result<()>>> {
        let worktree = self.worktree_for_entry(entry_id, cx)?;
        if worktree.read(cx).library_name().is_some() {
            return Some(Task::ready(Err(library_read_only_error())));
        }
        cx.emit(Event::DeletedEntry(worktree.read(cx).id(), entry_id));
        worktree.update(cx, |worktree, cx| worktree.delete_entry(entry_id, cx))
    }

    #[inline]
    pub fn restore_entry(
        &self,
        worktree_id: WorktreeId,
        trash_id: TrashId,
        cx: &mut Context<'_, Self>,
    ) -> Task<Result<ProjectPath>> {
        let Some(worktree) = self.worktree_for_id(worktree_id, cx) else {
            return Task::ready(Err(anyhow!("No worktree for id {worktree_id:?}")));
        };

        cx.spawn(async move |_, cx| {
            let entry = worktree.update(cx, |worktree, cx| worktree.restore_entry(trash_id, cx)).await?;

            Ok(ProjectPath { worktree_id, path: entry.path })
        })
    }

    #[inline]
    pub fn expand_entry(
        &mut self,
        worktree_id: WorktreeId,
        entry_id: ProjectEntryId,
        cx: &mut Context<Self>,
    ) -> Option<Task<Result<()>>> {
        let worktree = self.worktree_for_id(worktree_id, cx)?;
        worktree.update(cx, |worktree, cx| worktree.expand_entry(entry_id, cx))
    }

    pub fn expand_all_for_entry(
        &mut self,
        worktree_id: WorktreeId,
        entry_id: ProjectEntryId,
        cx: &mut Context<Self>,
    ) -> Option<Task<Result<()>>> {
        let worktree = self.worktree_for_id(worktree_id, cx)?;
        let task = worktree.update(cx, |worktree, cx| worktree.expand_all_for_entry(entry_id, cx));
        Some(cx.spawn(async move |this, cx| {
            task.context("no task")?.await?;
            this.update(cx, |_, cx| {
                cx.emit(Event::ExpandedAllForEntry(worktree_id, entry_id));
            })?;
            Ok(())
        }))
    }

    #[inline]
    pub fn close(&mut self, cx: &mut Context<Self>) {
        cx.emit(Event::Closed);
    }
    #[inline]
    pub fn create_buffer(
        &mut self,
        language: Option<Arc<Language>>,
        project_searchable: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<Entity<Buffer>>> {
        self.buffer_store.update(cx, |buffer_store, cx| buffer_store.create_buffer(language, project_searchable, cx))
    }

    #[inline]
    pub fn create_local_buffer(
        &mut self,
        text: &str,
        language: Option<Arc<Language>>,
        project_searchable: bool,
        cx: &mut Context<Self>,
    ) -> Entity<Buffer> {
        self.buffer_store
            .update(cx, |buffer_store, cx| buffer_store.create_local_buffer(text, language, project_searchable, cx))
    }

    pub fn open_path(
        &mut self,
        path: ProjectPath,
        cx: &mut Context<Self>,
    ) -> Task<Result<(Option<ProjectEntryId>, Entity<Buffer>)>> {
        let task = self.open_buffer(path, cx);
        cx.spawn(async move |_project, cx| {
            let buffer = task.await?;
            let project_entry_id =
                buffer.read_with(cx, |buffer, _cx| File::from_dyn(buffer.file()).and_then(File::project_entry_id));

            Ok((project_entry_id, buffer))
        })
    }

    pub fn open_local_buffer(
        &mut self,
        abs_path: impl AsRef<Path>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Entity<Buffer>>> {
        let worktree_task = self.find_or_create_worktree(abs_path.as_ref(), false, cx);
        cx.spawn(async move |this, cx| {
            let (worktree, relative_path) = worktree_task.await?;
            this.update(cx, |this, cx| this.open_buffer((worktree.read(cx).id(), relative_path), cx))?.await
        })
    }

    pub fn open_buffer(&mut self, path: impl Into<ProjectPath>, cx: &mut App) -> Task<Result<Entity<Buffer>>> {
        self.buffer_store.update(cx, |buffer_store, cx| buffer_store.open_buffer(path.into(), cx))
    }

    pub fn register_buffer_with_language_servers(&self, buffer: &Entity<Buffer>, cx: &mut App) -> OpenLspBufferHandle {
        self.lsp_store.update(cx, |lsp_store, cx| {
            lsp_store.register_buffer_with_language_servers(buffer, FxHashSet::default(), cx)
        })
    }

    pub fn open_uncommitted_diff(
        &mut self,
        buffer: Entity<Buffer>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Entity<BufferDiff>>> {
        self.git_store.update(cx, |git_store, cx| git_store.open_uncommitted_diff(buffer, cx))
    }

    /// Stages the worktree changes covered by `worktree_ranges` (in the worktree
    /// buffer's coordinates), acting on the given unstaged diff. Used by both the
    /// unstaged-changes view and the uncommitted (gutter) controls.
    fn stage_hunks(
        &self,
        buffer: Entity<Buffer>,
        unstaged_diff: Entity<BufferDiff>,
        worktree_ranges: Vec<Range<Anchor>>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.git_store.update(cx, |git_store, cx| git_store.stage_hunks(buffer, unstaged_diff, worktree_ranges, cx))
    }

    /// Unstages the worktree changes covered by `worktree_ranges` (in the worktree
    /// buffer's coordinates), acting on the given uncommitted diff. Used by the
    /// uncommitted (gutter) controls.
    fn unstage_uncommitted_hunks(
        &self,
        buffer: Entity<Buffer>,
        uncommitted_diff: Entity<BufferDiff>,
        worktree_ranges: Vec<Range<Anchor>>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.git_store.update(cx, |git_store, cx| {
            git_store.unstage_uncommitted_hunks(buffer, uncommitted_diff, worktree_ranges, cx)
        })
    }

    pub fn save_buffers(&self, buffers: FxHashSet<Entity<Buffer>>, cx: &mut Context<Self>) -> Task<Result<()>> {
        cx.spawn(async move |this, cx| {
            let save_tasks =
                buffers.into_iter().filter_map(|buffer| this.update(cx, |this, cx| this.save_buffer(buffer, cx)).ok());
            try_join_all(save_tasks).await?;
            Ok(())
        })
    }

    pub fn save_buffer(&self, buffer: Entity<Buffer>, cx: &mut Context<Self>) -> Task<Result<()>> {
        self.buffer_store.update(cx, |buffer_store, cx| buffer_store.save_buffer(buffer, cx))
    }

    pub fn save_buffer_as(
        &mut self,
        buffer: Entity<Buffer>,
        path: ProjectPath,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.buffer_store.update(cx, |buffer_store, cx| buffer_store.save_buffer_as(buffer.clone(), path, cx))
    }

    pub fn get_open_buffer(&self, path: &ProjectPath, cx: &App) -> Option<Entity<Buffer>> {
        self.buffer_store.read(cx).get_by_path(path)
    }

    fn register_buffer(&mut self, buffer: &Entity<Buffer>, cx: &mut Context<Self>) {
        self.request_buffer_diff_recalculation(buffer, cx);

        cx.subscribe(buffer, |this, buffer, event, cx| {
            this.on_buffer_event(buffer, event, cx);
        })
        .detach();
    }

    pub fn open_image(
        &mut self,
        path: impl Into<ProjectPath>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Entity<ImageItem>>> {
        let open_image_task = self.image_store.update(cx, |image_store, cx| image_store.open_image(path.into(), cx));

        let weak_project = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let image_item = open_image_task.await?;

            // Check if metadata already exists (e.g., for remote images)
            let needs_metadata = cx.read_entity(&image_item, |item, _| item.image_metadata.is_none());

            if needs_metadata {
                let project = weak_project.upgrade().context("Project dropped")?;
                let metadata = ImageItem::load_image_metadata(image_item.clone(), project, cx).await?;
                image_item.update(cx, |image_item, cx| {
                    image_item.image_metadata = Some(metadata);
                    cx.emit(ImageItemEvent::MetadataUpdated);
                });
            }

            Ok(image_item)
        })
    }

    fn on_buffer_store_event(&mut self, _: Entity<BufferStore>, event: &BufferStoreEvent, cx: &mut Context<Self>) {
        if let BufferStoreEvent::Added(buffer) = event {
            self.register_buffer(buffer, cx);
        }
    }

    fn on_image_store_event(&mut self, _: Entity<ImageStore>, event: &ImageStoreEvent, cx: &mut Context<Self>) {
        match event {
            ImageStoreEvent::ImageAdded(image) => {
                cx.subscribe(image, |this, image, event, cx| {
                    this.on_image_event(image, event, cx);
                })
                .detach();
            }
        }
    }

    fn on_lsp_store_event(&mut self, _: Entity<LspStore>, event: &LspStoreEvent, cx: &mut Context<Self>) {
        match event {
            LspStoreEvent::DiagnosticsUpdated { server_id, paths } => {
                cx.emit(Event::DiagnosticsUpdated { paths: paths.clone(), language_server_id: *server_id });
            }
            LspStoreEvent::LanguageServerAdded(server_id, name, worktree_id) => {
                cx.emit(Event::LanguageServerAdded(*server_id, name.clone(), *worktree_id));
            }
            LspStoreEvent::LanguageServerRemoved(server_id) => cx.emit(Event::LanguageServerRemoved(*server_id)),
            LspStoreEvent::LanguageServerLog(server_id, log_type, string) => {
                cx.emit(Event::LanguageServerLog(*server_id, log_type.clone(), string.clone()));
            }
            LspStoreEvent::LanguageDetected { buffer, new_language } => {
                let Some(_) = new_language else {
                    cx.emit(Event::LanguageNotFound(buffer.clone()));
                    return;
                };
            }
            LspStoreEvent::RefreshInlayHints { server_id } => {
                cx.emit(Event::RefreshInlayHints { server_id: *server_id });
            }
            LspStoreEvent::RefreshSemanticTokens { server_id } => {
                cx.emit(Event::RefreshSemanticTokens { server_id: *server_id });
            }
            LspStoreEvent::RefreshCodeLens { server_id } => cx.emit(Event::RefreshCodeLens { server_id: *server_id }),
            LspStoreEvent::RefreshDocumentColors { server_id } => {
                cx.emit(Event::RefreshDocumentColors { server_id: *server_id });
            }
            LspStoreEvent::RefreshDocumentLinks { server_id } => {
                cx.emit(Event::RefreshDocumentLinks { server_id: *server_id });
            }
            LspStoreEvent::RefreshDocumentHighlights { server_id } => {
                cx.emit(Event::RefreshDocumentHighlights { server_id: *server_id });
            }
            LspStoreEvent::RefreshFoldingRanges { server_id } => {
                cx.emit(Event::RefreshFoldingRanges { server_id: *server_id });
            }
            LspStoreEvent::RefreshDocumentSymbols { server_id } => {
                cx.emit(Event::RefreshDocumentSymbols { server_id: *server_id });
            }
            LspStoreEvent::LanguageServerPrompt(prompt) => cx.emit(Event::LanguageServerPrompt(prompt.clone())),
            LspStoreEvent::LanguageServerShowDocument(request) => {
                cx.emit(Event::LanguageServerShowDocument(request.clone()));
            }
            LspStoreEvent::DiskBasedDiagnosticsStarted { language_server_id } => {
                cx.emit(Event::DiskBasedDiagnosticsStarted { language_server_id: *language_server_id });
            }
            LspStoreEvent::DiskBasedDiagnosticsFinished { language_server_id } => {
                cx.emit(Event::DiskBasedDiagnosticsFinished { language_server_id: *language_server_id });
            }
            LspStoreEvent::LanguageServerRegisteredForBuffer {
                language_server_id,
                name,
                buffer_id,
                buffer_abs_path,
            } => cx.emit(Event::LanguageServerBufferRegistered {
                buffer_id: *buffer_id,
                server_id: *language_server_id,
                buffer_abs_path: buffer_abs_path.clone(),
                name: name.clone(),
            }),
            LspStoreEvent::LanguageServerStatus { .. } | LspStoreEvent::PendingWorkUpdated => {}
            LspStoreEvent::Notification(message) => {
                cx.emit(Event::Toast { notification_id: "lsp".into(), message: message.clone(), link: None });
            }
            LspStoreEvent::SnippetEdit { buffer_id, edits } => cx.emit(Event::SnippetEdit(*buffer_id, edits.clone())),
            LspStoreEvent::TriggerRename { buffer_id } => cx.emit(Event::TriggerRename(*buffer_id)),
            LspStoreEvent::WorkspaceEditApplied(transaction) => {
                cx.emit(Event::WorkspaceEditApplied(transaction.clone()));
            }
        }
    }

    fn on_worktree_store_event(
        &mut self,
        _: Entity<WorktreeStore>,
        event: &WorktreeStoreEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            WorktreeStoreEvent::Added(worktree) => {
                cx.emit(Event::WorktreeAdded(worktree.read(cx).id()));
            }
            WorktreeStoreEvent::Removed(_, id) => {
                cx.emit(Event::WorktreeRemoved(*id));
            }
            WorktreeStoreEvent::OrderChanged => cx.emit(Event::WorktreeOrderChanged),
            WorktreeStoreEvent::UpdatedEntries(worktree_id, changes) => {
                cx.emit(Event::WorktreeUpdatedEntries(*worktree_id, Arc::clone(changes)));
                if self.pending_active_path.as_ref().is_some_and(|path| path.worktree_id == *worktree_id) {
                    let pending_active_path = self.pending_active_path.take();
                    self.set_active_path(pending_active_path, cx);
                }
            }
            WorktreeStoreEvent::DeletedEntry(worktree_id, id) => {
                cx.emit(Event::DeletedEntry(*worktree_id, *id));
            }
            // Listen to the GitStore instead.
            WorktreeStoreEvent::UpdatedGitRepositories(_, _) => {}
        }
    }

    fn on_buffer_event(&mut self, buffer: Entity<Buffer>, event: &BufferEvent, cx: &mut Context<Self>) -> Option<()> {
        if matches!(event, BufferEvent::Edited | BufferEvent::Reloaded) {
            self.request_buffer_diff_recalculation(&buffer, cx);
        }

        if matches!(event, BufferEvent::ReloadNeeded) {
            self.reload_buffers(std::iter::once(buffer).collect(), true, cx).detach_and_log_err(cx);
        }

        None
    }

    fn on_image_event(&self, image: Entity<ImageItem>, event: &ImageItemEvent, cx: &mut Context<Self>) -> Option<()> {
        if matches!(event, ImageItemEvent::ReloadNeeded) {
            self.reload_images(std::iter::once(image).collect(), cx).detach_and_log_err(cx);
        }

        None
    }

    fn request_buffer_diff_recalculation(&mut self, buffer: &Entity<Buffer>, cx: &mut Context<Self>) {
        self.buffers_needing_diff.insert(buffer.downgrade());
        if self.buffers_needing_diff.len() == 1 {
            let this = cx.weak_entity();
            cx.defer(move |cx| {
                if let Some(this) = this.upgrade() {
                    this.update(cx, |this, cx| {
                        this.recalculate_buffer_diffs(cx).detach();
                    });
                }
            });
        }
    }

    fn recalculate_buffer_diffs(&self, cx: &Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                let task = this
                    .update(cx, |this, cx| {
                        let buffers =
                            this.buffers_needing_diff.drain().filter_map(|buffer| buffer.upgrade()).collect::<Vec<_>>();
                        if buffers.is_empty() {
                            None
                        } else {
                            Some(
                                this.git_store
                                    .update(cx, |git_store, cx| git_store.recalculate_buffer_diffs(buffers, cx)),
                            )
                        }
                    })
                    .ok()
                    .flatten();

                if let Some(task) = task {
                    task.await;
                } else {
                    break;
                }
            }
        })
    }

    pub fn set_language_for_buffer(
        &mut self,
        buffer: &Entity<Buffer>,
        new_language: Arc<Language>,
        cx: &mut Context<Self>,
    ) {
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.set_language_for_buffer(buffer, new_language, cx));
    }

    pub fn restart_language_servers_for_buffers(
        &mut self,
        buffers: Vec<Entity<Buffer>>,
        only_restart_servers: FxHashSet<LanguageServerSelector>,
        cx: &mut Context<Self>,
    ) {
        self.lsp_store.update(cx, |lsp_store, cx| {
            lsp_store.restart_language_servers_for_buffers(buffers, only_restart_servers, cx);
        });
    }

    pub fn stop_language_servers_for_buffers(
        &mut self,
        buffers: Vec<Entity<Buffer>>,
        also_restart_servers: FxHashSet<LanguageServerSelector>,
        cx: &mut Context<Self>,
    ) {
        self.lsp_store
            .update(cx, |lsp_store, cx| lsp_store.stop_language_servers_for_buffers(buffers, also_restart_servers, cx))
            .detach_and_log_err(cx);
    }

    pub fn cancel_language_server_work_for_buffers(
        &mut self,
        buffers: impl IntoIterator<Item = Entity<Buffer>>,
        cx: &mut Context<Self>,
    ) {
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.cancel_language_server_work_for_buffers(buffers, cx));
    }

    pub fn cancel_language_server_work(
        &mut self,
        server_id: LanguageServerId,
        token_to_cancel: Option<ProgressToken>,
        cx: &mut Context<Self>,
    ) {
        self.lsp_store
            .update(cx, |lsp_store, cx| lsp_store.cancel_language_server_work(server_id, token_to_cancel, cx));
    }

    pub fn language_server_statuses<'a>(
        &'a self,
        cx: &'a App,
    ) -> impl DoubleEndedIterator<Item = (LanguageServerId, &'a LanguageServerStatus)> {
        self.lsp_store.read(cx).language_server_statuses()
    }

    pub fn last_formatting_failure<'a>(&self, cx: &'a App) -> Option<&'a str> {
        self.lsp_store.read(cx).last_formatting_failure()
    }

    pub fn reset_last_formatting_failure(&self, cx: &mut App) {
        self.lsp_store.update(cx, |store, _| store.reset_last_formatting_failure());
    }

    pub fn reload_buffers(
        &self,
        buffers: FxHashSet<Entity<Buffer>>,
        push_to_history: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<ProjectTransaction>> {
        self.buffer_store.update(cx, |buffer_store, cx| buffer_store.reload_buffers(buffers, push_to_history, cx))
    }

    fn reload_images(&self, images: FxHashSet<Entity<ImageItem>>, cx: &mut Context<Self>) -> Task<Result<()>> {
        self.image_store.update(cx, |image_store, cx| image_store.reload_images(images, cx))
    }

    pub fn format(
        &mut self,
        buffers: FxHashSet<Entity<Buffer>>,
        target: LspFormatTarget,
        push_to_history: bool,
        cx: &mut Context<Project>,
    ) -> Task<Result<ProjectTransaction>> {
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.format(buffers, target, push_to_history, cx))
    }

    pub fn supports_range_formatting(&self, buffer: &Entity<Buffer>, cx: &App) -> bool {
        self.lsp_store.read(cx).supports_range_formatting(buffer, cx)
    }

    pub fn definitions<T: ToPointUtf16>(
        &mut self,
        buffer: &Entity<Buffer>,
        position: T,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<Vec<LocationLink>>>> {
        let position = position.to_point_utf16(buffer.read(cx));
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.definitions(buffer, position, cx))
    }

    pub fn declarations<T: ToPointUtf16>(
        &mut self,
        buffer: &Entity<Buffer>,
        position: T,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<Vec<LocationLink>>>> {
        let position = position.to_point_utf16(buffer.read(cx));
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.declarations(buffer, position, cx))
    }

    pub fn type_definitions<T: ToPointUtf16>(
        &mut self,
        buffer: &Entity<Buffer>,
        position: T,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<Vec<LocationLink>>>> {
        let position = position.to_point_utf16(buffer.read(cx));
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.type_definitions(buffer, position, cx))
    }

    pub fn implementations<T: ToPointUtf16>(
        &mut self,
        buffer: &Entity<Buffer>,
        position: T,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<Vec<LocationLink>>>> {
        let position = position.to_point_utf16(buffer.read(cx));
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.implementations(buffer, position, cx))
    }

    pub fn references<T: ToPointUtf16>(
        &mut self,
        buffer: &Entity<Buffer>,
        position: T,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<Vec<Location>>>> {
        let position = position.to_point_utf16(buffer.read(cx));
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.references(buffer, position, cx))
    }

    pub fn document_highlights<T: ToPointUtf16>(
        &mut self,
        buffer: &Entity<Buffer>,
        position: T,
        cx: &mut Context<Self>,
    ) -> Task<Result<Vec<DocumentHighlight>>> {
        let position = position.to_point_utf16(buffer.read(cx));
        self.request_lsp(buffer.clone(), LanguageServerToQuery::FirstCapable, GetDocumentHighlights { position }, cx)
    }

    pub fn document_symbols(
        &mut self,
        buffer: &Entity<Buffer>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Vec<DocumentSymbol>>> {
        self.request_lsp(buffer.clone(), LanguageServerToQuery::FirstCapable, GetDocumentSymbols, cx)
    }

    pub fn symbols(&self, query: &str, cx: &mut Context<Self>) -> Task<Result<Vec<Symbol>>> {
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.symbols(query, cx))
    }

    pub fn open_buffer_for_symbol(&mut self, symbol: &Symbol, cx: &mut Context<Self>) -> Task<Result<Entity<Buffer>>> {
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.open_buffer_for_symbol(symbol, cx))
    }

    pub fn open_local_buffer_via_lsp(
        &mut self,
        abs_path: lsp_types::Uri,
        language_server_id: LanguageServerId,
        cx: &mut Context<Self>,
    ) -> Task<Result<Entity<Buffer>>> {
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.open_local_buffer_via_lsp(abs_path, language_server_id, cx))
    }

    pub fn hover<T: ToPointUtf16>(
        &self,
        buffer: &Entity<Buffer>,
        position: T,
        cx: &mut Context<Self>,
    ) -> Task<Option<Vec<Hover>>> {
        let position = position.to_point_utf16(buffer.read(cx));
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.hover(buffer, position, cx))
    }

    pub fn linked_edits(
        &self,
        buffer: &Entity<Buffer>,
        position: Anchor,
        cx: &mut Context<Self>,
    ) -> Task<Result<Vec<Range<Anchor>>>> {
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.linked_edits(buffer, position, cx))
    }

    pub fn completions<T: ToOffset + ToPointUtf16>(
        &self,
        buffer: &Entity<Buffer>,
        position: T,
        context: CompletionContext,
        cx: &mut Context<Self>,
    ) -> Task<Result<Vec<CompletionResponse>>> {
        let position = position.to_point_utf16(buffer.read(cx));
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.completions(buffer, position, context, cx))
    }

    pub fn code_actions<T: Clone + ToOffset>(
        &mut self,
        buffer_handle: &Entity<Buffer>,
        range: Range<T>,
        kinds: Option<Vec<CodeActionKind>>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<Vec<CodeAction>>>> {
        let buffer = buffer_handle.read(cx);
        let range = buffer.anchor_before(range.start)..buffer.anchor_before(range.end);
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.code_actions(buffer_handle, range, kinds, cx))
    }

    pub fn apply_code_action(
        &self,
        buffer_handle: Entity<Buffer>,
        action: CodeAction,
        push_to_history: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<ProjectTransaction>> {
        self.lsp_store
            .update(cx, |lsp_store, cx| lsp_store.apply_code_action(buffer_handle, action, push_to_history, cx))
    }

    pub fn apply_code_action_kind(
        &self,
        buffers: FxHashSet<Entity<Buffer>>,
        kind: CodeActionKind,
        push_to_history: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<ProjectTransaction>> {
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.apply_code_action_kind(buffers, kind, push_to_history, cx))
    }

    pub fn prepare_rename<T: ToPointUtf16>(
        &mut self,
        buffer: Entity<Buffer>,
        position: T,
        cx: &mut Context<Self>,
    ) -> Task<Result<PrepareRenameResponse>> {
        let position = position.to_point_utf16(buffer.read(cx));
        self.request_lsp(buffer, LanguageServerToQuery::FirstCapable, PrepareRename { position }, cx)
    }

    pub fn perform_rename<T: ToPointUtf16>(
        &mut self,
        buffer: Entity<Buffer>,
        position: T,
        new_name: String,
        language_server_id: Option<LanguageServerId>,
        cx: &mut Context<Self>,
    ) -> Task<Result<ProjectTransaction>> {
        let push_to_history = true;
        let position = position.to_point_utf16(buffer.read(cx));
        let mut request = PerformRename { position, new_name, push_to_history, language_server_id };
        if let Some(server_id) = request.language_server_id {
            let server_is_capable = self.lsp_store.update(cx, |lsp_store, cx| {
                lsp_store.language_server_capable_of_lsp_request(&buffer, server_id, &request, cx)
            });
            if !server_is_capable {
                request.language_server_id = None;
            }
        }
        let server_to_query =
            request.language_server_id.map_or(LanguageServerToQuery::FirstCapable, LanguageServerToQuery::Other);
        self.request_lsp(buffer, server_to_query, request, cx)
    }

    pub fn on_type_format<T: ToPointUtf16>(
        &mut self,
        buffer: Entity<Buffer>,
        position: T,
        trigger: String,
        push_to_history: bool,
        cx: &mut Context<Self>,
    ) -> Option<Task<Result<Option<Transaction>>>> {
        self.lsp_store
            .update(cx, |lsp_store, cx| lsp_store.on_type_format(buffer, position, trigger, push_to_history, cx))
    }

    fn search_impl(&self, query: SearchQuery, cx: &Context<Self>) -> SearchResultsHandle {
        let searcher = if query.is_opened_only() {
            Search::open_buffers_only(
                self.buffer_store.clone(),
                self.worktree_store.clone(),
                Search::MAX_SEARCH_RESULT_FILES + 1,
            )
        } else {
            Search::local(
                Arc::clone(&self.fs),
                self.buffer_store.clone(),
                self.worktree_store.clone(),
                Search::MAX_SEARCH_RESULT_FILES + 1,
                cx,
            )
        };
        searcher.into_handle(query, cx)
    }

    pub fn search(&mut self, query: SearchQuery, cx: &mut Context<Self>) -> SearchResults<SearchResult> {
        self.search_impl(query, cx).results(cx)
    }

    pub fn request_lsp<R: LspCommand>(
        &mut self,
        buffer_handle: Entity<Buffer>,
        server: LanguageServerToQuery,
        request: R,
        cx: &mut Context<Self>,
    ) -> Task<Result<R::Response>>
    where
        <R::LspRequest as Request>::Result: Send,
        <R::LspRequest as Request>::Params: Send,
    {
        self.lsp_store.update(cx, |lsp_store, cx| lsp_store.request_lsp(buffer_handle, server, request, cx))
    }

    /// Move a worktree to a new position in the worktree order.
    ///
    /// The worktree will moved to the opposite side of the destination worktree.
    ///
    /// # Example
    ///
    /// Given the worktree order `[11, 22, 33]` and a call to move worktree `22` to `33`,
    /// worktree_order will be updated to produce the indexes `[11, 33, 22]`.
    ///
    /// Given the worktree order `[11, 22, 33]` and a call to move worktree `22` to `11`,
    /// worktree_order will be updated to produce the indexes `[22, 11, 33]`.
    ///
    /// # Errors
    ///
    /// An error will be returned if the worktree or destination worktree are not found.
    pub fn move_worktree(&mut self, source: WorktreeId, destination: WorktreeId, cx: &mut Context<Self>) -> Result<()> {
        self.worktree_store.update(cx, |worktree_store, cx| worktree_store.move_worktree(source, destination, cx))
    }

    pub fn find_or_create_worktree(
        &mut self,
        abs_path: impl AsRef<Path>,
        visible: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<(Entity<Worktree>, Arc<RelPath>)>> {
        self.worktree_store
            .update(cx, |worktree_store, cx| worktree_store.find_or_create_worktree(abs_path, visible, cx))
    }

    pub fn find_worktree(&self, abs_path: &Path, cx: &App) -> Option<(Entity<Worktree>, Arc<RelPath>)> {
        self.worktree_store.read(cx).find_worktree(abs_path, cx)
    }

    /// Returns the resolved version of `path`, that was found in `buffer`, if it exists.
    pub fn resolve_path_in_buffer(
        &self,
        path: &str,
        buffer: &Entity<Buffer>,
        cx: &mut Context<Self>,
    ) -> Task<Option<ResolvedPath>> {
        if Path::new(path).has_root() || path.starts_with('~') {
            self.resolve_abs_path(path, cx)
        } else {
            self.resolve_path_in_worktrees(path, buffer, cx)
        }
    }

    pub fn resolve_abs_file_path(&self, path: &str, cx: &mut Context<Self>) -> Task<Option<ResolvedPath>> {
        let resolve_task = self.resolve_abs_path(path, cx);
        cx.background_spawn(async move {
            let resolved_path = resolve_task.await;
            resolved_path.filter(ResolvedPath::is_file)
        })
    }

    pub fn resolve_abs_path(&self, path: &str, cx: &App) -> Task<Option<ResolvedPath>> {
        let expanded = PathBuf::from(util::paths::expand_tilde(path).into_owned());
        let fs = Arc::clone(&self.fs);
        cx.background_spawn(async move {
            let metadata = fs.metadata(&expanded).await.ok().flatten();

            metadata.map(|metadata| ResolvedPath::AbsPath {
                path: expanded.to_string_lossy().into_owned(),
                is_dir: metadata.is_dir,
            })
        })
    }

    fn resolve_path_in_worktrees(
        &self,
        path: &str,
        buffer: &Entity<Buffer>,
        cx: &Context<Self>,
    ) -> Task<Option<ResolvedPath>> {
        let mut candidates = vec![];
        if let Ok(path) = RelPath::new(path.as_ref()) {
            candidates.push(path.into_arc());
        }

        if let Some(file) = buffer.read(cx).file()
            && let Some(dir) = file.path().parent()
            && let Some(joined) = path::join(dir.display(), path)
            && let Some(joined) = RelPath::new(joined.as_ref()).ok()
        {
            candidates.push(joined.into_arc());
        }

        let buffer_worktree_id = buffer.read(cx).file().map(|file| file.worktree_id(cx));
        let worktrees_with_ids: Vec<_> = self
            .worktrees(cx)
            .map(|worktree| {
                let id = worktree.read(cx).id();
                (worktree, id)
            })
            .collect();

        cx.spawn(async move |_, cx| {
            if let Some(buffer_worktree_id) = buffer_worktree_id
                && let Some((worktree, _)) = worktrees_with_ids.iter().find(|(_, id)| *id == buffer_worktree_id)
            {
                for candidate in &candidates {
                    if let Some(path) = Self::resolve_path_in_worktree(worktree, candidate, cx) {
                        return Some(path);
                    }
                }
            }
            for (worktree, id) in worktrees_with_ids {
                if Some(id) == buffer_worktree_id {
                    continue;
                }
                for candidate in &candidates {
                    if let Some(path) = Self::resolve_path_in_worktree(&worktree, candidate, cx) {
                        return Some(path);
                    }
                }
            }
            None
        })
    }

    fn resolve_path_in_worktree(worktree: &Entity<Worktree>, path: &RelPath, cx: &AsyncApp) -> Option<ResolvedPath> {
        worktree.read_with(cx, |worktree, _| {
            worktree.entry_for_path(path).map(|entry| {
                let project_path = ProjectPath { worktree_id: worktree.id(), path: Arc::clone(&entry.path) };
                ResolvedPath::ProjectPath { project_path, is_dir: entry.is_dir() }
            })
        })
    }

    pub fn create_worktree(
        &mut self,
        abs_path: impl AsRef<Path>,
        visible: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<Entity<Worktree>>> {
        self.worktree_store.update(cx, |worktree_store, cx| worktree_store.create_worktree(abs_path, visible, cx))
    }

    pub fn remove_worktree(&mut self, id_to_remove: WorktreeId, cx: &mut Context<Self>) {
        self.worktree_store.update(cx, |worktree_store, cx| {
            worktree_store.remove_worktree(id_to_remove, cx);
        });
    }

    pub fn set_active_path(&mut self, entry: Option<ProjectPath>, cx: &mut Context<Self>) {
        if let Some(project_path) = &entry {
            self.worktree_store
                .update(cx, |worktree_store, cx| worktree_store.show_library(project_path.worktree_id, cx));
        }
        let new_active_entry = entry.as_ref().and_then(|project_path| {
            let worktree = self.worktree_for_id(project_path.worktree_id, cx)?;
            let entry = worktree.read(cx).entry_for_path(&project_path.path)?;
            Some(entry.id)
        });
        self.pending_active_path = if new_active_entry.is_none() { entry } else { None };
        if new_active_entry != self.active_entry {
            self.active_entry = new_active_entry;
            self.lsp_store.update(cx, |lsp_store, _| {
                lsp_store.set_active_entry(new_active_entry);
            });
            cx.emit(Event::ActiveEntryChanged(new_active_entry));
        }
    }

    pub fn language_servers_running_disk_based_diagnostics<'a>(
        &'a self,
        cx: &'a App,
    ) -> impl Iterator<Item = LanguageServerId> + 'a {
        self.lsp_store.read(cx).language_servers_running_disk_based_diagnostics()
    }

    pub fn diagnostic_summary(&self, include_ignored: bool, cx: &App) -> DiagnosticSummary {
        self.lsp_store.read(cx).diagnostic_summary(include_ignored, cx)
    }

    /// Returns a summary of the diagnostics for the provided project path only.
    pub fn diagnostic_summary_for_path(&self, path: &ProjectPath, cx: &App) -> DiagnosticSummary {
        self.lsp_store.read(cx).diagnostic_summary_for_path(path, cx)
    }

    pub fn diagnostic_summaries<'a>(
        &'a self,
        include_ignored: bool,
        cx: &'a App,
    ) -> impl Iterator<Item = (ProjectPath, LanguageServerId, DiagnosticSummary)> + 'a {
        self.lsp_store.read(cx).diagnostic_summaries(include_ignored, cx)
    }

    const fn active_entry(&self) -> Option<ProjectEntryId> {
        self.active_entry
    }

    pub fn entry_for_path<'a>(&'a self, path: &ProjectPath, cx: &'a App) -> Option<&'a Entry> {
        self.worktree_store.read(cx).entry_for_path(path, cx)
    }

    pub fn path_for_entry(&self, entry_id: ProjectEntryId, cx: &App) -> Option<ProjectPath> {
        let worktree = self.worktree_for_entry(entry_id, cx)?;
        let worktree = worktree.read(cx);
        let worktree_id = worktree.id();
        let path = Arc::clone(&worktree.entry_for_id(entry_id)?.path);
        Some(ProjectPath { worktree_id, path })
    }

    pub fn absolute_path(&self, project_path: &ProjectPath, cx: &App) -> Option<PathBuf> {
        Some(self.worktree_for_id(project_path.worktree_id, cx)?.read(cx).absolutize(&project_path.path))
    }

    /// Attempts to find a `ProjectPath` corresponding to the given path. If the path
    /// is a *full path*, meaning it starts with the root name of a worktree, we'll locate
    /// it in that worktree. Otherwise, we'll attempt to find it as a relative path in
    /// the first visible worktree that has an entry for that relative path.
    ///
    /// We use this to resolve edit steps, when there's a chance an LLM may omit the workree
    /// root name from paths.
    ///
    /// # Arguments
    ///
    /// * `path` - An absolute path, or a full path that starts with a worktree root name, or a
    ///   relative path within a visible worktree.
    /// * `cx` - A reference to the `AppContext`.
    ///
    /// # Returns
    ///
    /// Returns `Some(ProjectPath)` if a matching worktree is found, otherwise `None`.
    pub fn find_project_path(&self, path: impl AsRef<Path>, cx: &App) -> Option<ProjectPath> {
        let path = path.as_ref();
        let worktree_store = self.worktree_store.read(cx);

        if path.has_root() {
            for worktree in worktree_store.visible_worktrees(cx) {
                let worktree_abs_path = worktree.read(cx).abs_path();

                if let Ok(relative_path) = path.strip_prefix(worktree_abs_path)
                    && let Ok(path) = RelPath::new(relative_path)
                {
                    return Some(ProjectPath { worktree_id: worktree.read(cx).id(), path: path.into_arc() });
                }
            }
        } else {
            // First pass: for each worktree, try two interpretations of the path and
            // return whichever finds an existing entry first:
            //   (a) Strip the worktree root name as a prefix.
            //   (b) Treat the path as a literal worktree-relative path.
            for worktree in worktree_store.visible_worktrees(cx) {
                let worktree = worktree.read(cx);
                if let Ok(relative_path) = path.strip_prefix(worktree.root_name().as_std_path())
                    && let Ok(rel_path) = RelPath::new(relative_path)
                    && let Some(entry) = worktree.entry_for_path(&rel_path)
                {
                    return Some(ProjectPath { worktree_id: worktree.id(), path: Arc::clone(&entry.path) });
                }
                if let Ok(rel_path) = RelPath::new(path)
                    && let Some(entry) = worktree.entry_for_path(&rel_path)
                {
                    return Some(ProjectPath { worktree_id: worktree.id(), path: Arc::clone(&entry.path) });
                }
            }

            // Second pass: strip the worktree root name prefix without requiring the
            // entry to exist, to allow resolving paths that don't exist yet.
            for worktree in worktree_store.visible_worktrees(cx) {
                let worktree_root_name = worktree.read(cx).root_name();
                if let Ok(relative_path) = path.strip_prefix(worktree_root_name.as_std_path())
                    && let Ok(path) = RelPath::new(relative_path)
                {
                    return Some(ProjectPath { worktree_id: worktree.read(cx).id(), path: path.into_arc() });
                }
            }
        }

        None
    }

    /// If there's only one visible worktree, returns the given worktree-relative path with no prefix.
    ///
    /// Otherwise, returns the full path for the project path (obtained by prefixing the worktree-relative path with the name of the worktree).
    pub fn short_full_path_for_project_path(&self, project_path: &ProjectPath, cx: &App) -> Option<String> {
        if self.visible_worktrees(cx).take(2).count() < 2 {
            return Some(project_path.path.display().to_owned());
        }
        self.worktree_for_id(project_path.worktree_id, cx).map(|worktree| {
            let worktree_name = worktree.read(cx).root_name();
            worktree_name.join(&project_path.path).display().to_owned()
        })
    }

    pub fn project_path_for_absolute_path(&self, abs_path: &Path, cx: &App) -> Option<ProjectPath> {
        self.worktree_store.read(cx).project_path_for_absolute_path(abs_path, cx)
    }

    pub fn blame_buffer(
        &self,
        buffer: &Entity<Buffer>,
        version: Option<clock::Global>,
        cx: &mut App,
    ) -> Task<Result<Option<Blame>>> {
        self.git_store.update(cx, |git_store, cx| git_store.blame_buffer(buffer, version, cx))
    }

    /// Iterator of all open buffers that have unsaved changes.
    pub fn dirty_buffers<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = ProjectPath> + 'a {
        self.buffer_store.read(cx).buffers().filter_map(|buf| {
            let buf = buf.read(cx);
            if buf.is_dirty() { buf.project_path(cx) } else { None }
        })
    }

    pub fn any_language_server_supports_inlay_hints(&self, buffer: &Buffer, cx: &mut App) -> bool {
        let Some(language) = buffer.language().cloned() else {
            return false;
        };
        self.lsp_store.update(cx, |lsp_store, _| {
            let relevant_language_servers = lsp_store
                .languages
                .lsp_adapters(&language.name())
                .into_iter()
                .map(|lsp_adapter| lsp_adapter.name())
                .collect::<FxHashSet<_>>();
            lsp_store
                .language_server_statuses()
                .filter_map(|(server_id, server_status)| {
                    relevant_language_servers.contains(&server_status.name).then_some(server_id)
                })
                .filter_map(|server_id| lsp_store.lsp_server_capabilities.get(&server_id))
                .any(InlayHints::check_capabilities)
        })
    }

    pub fn any_language_server_supports_document_highlights(&self, buffer: &Buffer, cx: &mut App) -> bool {
        let Some(language) = buffer.language().cloned() else {
            return false;
        };
        let lsp_store = self.lsp_store.read(cx);
        let relevant_language_servers = lsp_store
            .languages
            .lsp_adapters(&language.name())
            .into_iter()
            .map(|lsp_adapter| lsp_adapter.name())
            .collect::<FxHashSet<_>>();
        lsp_store
            .language_server_statuses()
            .filter_map(|(server_id, server_status)| {
                relevant_language_servers.contains(&server_status.name).then_some(server_id)
            })
            .filter_map(|server_id| lsp_store.lsp_server_capabilities.get(&server_id))
            .any(|capabilities| {
                capabilities.document_highlight_provider.as_ref().is_some_and(|capability| match capability {
                    lsp_types::OneOf::Left(supported) => *supported,
                    lsp_types::OneOf::Right(_) => true,
                })
            })
    }

    pub fn any_language_server_supports_semantic_tokens(&self, buffer: &Buffer, cx: &mut App) -> bool {
        let Some(language) = buffer.language().cloned() else {
            return false;
        };
        let lsp_store = self.lsp_store.read(cx);
        let relevant_language_servers = lsp_store
            .languages
            .lsp_adapters(&language.name())
            .into_iter()
            .map(|lsp_adapter| lsp_adapter.name())
            .collect::<FxHashSet<_>>();
        lsp_store
            .language_server_statuses()
            .filter_map(|(server_id, server_status)| {
                relevant_language_servers.contains(&server_status.name).then_some(server_id)
            })
            .filter_map(|server_id| lsp_store.lsp_server_capabilities.get(&server_id))
            .any(|capabilities| capabilities.semantic_tokens_provider.is_some())
    }

    pub fn language_server_id_for_name(
        &self,
        buffer: &Buffer,
        name: &LanguageServerName,
        cx: &App,
    ) -> Option<LanguageServerId> {
        let language = buffer.language()?;
        let relevant_language_servers = self
            .languages
            .lsp_adapters(&language.name())
            .into_iter()
            .map(|lsp_adapter| lsp_adapter.name())
            .collect::<FxHashSet<_>>();
        if !relevant_language_servers.contains(name) {
            return None;
        }
        let opened_in_servers = self.lsp_store.read(cx).language_server_ids_for_opened_buffer(buffer.buffer_id());
        self.language_server_statuses(cx)
            .filter(|(_, server_status)| relevant_language_servers.contains(&server_status.name))
            .find_map(|(server_id, server_status)| {
                (&server_status.name == name
                    && opened_in_servers.is_none_or(|server_ids| server_ids.contains(&server_id)))
                .then_some(server_id)
            })
    }

    pub fn git_config(&self, path: Arc<Path>, args: Vec<String>, cx: &App) -> Task<Result<String>> {
        self.git_store.read(cx).git_config(path, args, cx)
    }

    pub const fn buffer_store(&self) -> &Entity<BufferStore> {
        &self.buffer_store
    }

    pub const fn git_store(&self) -> &Entity<GitStore> {
        &self.git_store
    }

    pub fn active_repository(&self, cx: &App) -> Option<Entity<Repository>> {
        self.git_store.read(cx).active_repository()
    }

    pub fn repositories<'a>(&self, cx: &'a App) -> &'a FxHashMap<RepositoryId, Entity<Repository>> {
        self.git_store.read(cx).repositories()
    }

    pub fn status_for_buffer_id(&self, buffer_id: BufferId, cx: &App) -> Option<FileStatus> {
        self.git_store.read(cx).status_for_buffer_id(buffer_id, cx)
    }

    pub fn worktree_paths(&self, cx: &App) -> WorktreePaths {
        self.worktree_store.read(cx).paths(cx)
    }
}

pub fn path_suffix(path: &Path, detail: usize) -> String {
    let mut components: Vec<_> = path
        .components()
        .rev()
        .filter_map(|component| match component {
            Component::Normal(s) => Some(s.to_string_lossy()),
            _ => None,
        })
        .take(detail + 1)
        .collect();
    components.reverse();
    components.join("/")
}

pub struct PathMatchCandidateSet {
    pub snapshot: Snapshot,
    pub include_ignored: bool,
    pub include_root_name: bool,
    pub candidates: Candidates,
}

pub enum Candidates {
    /// Only consider directories.
    Directories,
    /// Only consider files.
    Files,
    /// Consider directories and files.
    Entries,
}

impl<'a> fuzzy::PathMatchCandidateSet<'a> for PathMatchCandidateSet {
    type Candidates = PathMatchCandidateSetIter<'a>;
    fn id(&self) -> usize {
        self.snapshot.id().to_usize()
    }
    fn len(&self) -> usize {
        match self.candidates {
            Candidates::Files => {
                if self.include_ignored {
                    self.snapshot.file_count()
                } else {
                    self.snapshot.visible_file_count()
                }
            }
            Candidates::Directories => {
                if self.include_ignored {
                    self.snapshot.dir_count()
                } else {
                    self.snapshot.visible_dir_count()
                }
            }
            Candidates::Entries => {
                if self.include_ignored {
                    self.snapshot.entry_count()
                } else {
                    self.snapshot.visible_entry_count()
                }
            }
        }
    }
    fn prefix(&self) -> Arc<RelPath> {
        if self.snapshot.root_entry().is_some_and(Entry::is_file) || self.include_root_name {
            self.snapshot.root_name().into()
        } else {
            RelPath::empty_arc()
        }
    }
    fn root_is_file(&self) -> bool {
        self.snapshot.root_entry().is_some_and(Entry::is_file)
    }
    fn candidates(&'a self, start: usize) -> Self::Candidates {
        PathMatchCandidateSetIter {
            traversal: match self.candidates {
                Candidates::Directories => self.snapshot.directories(self.include_ignored, start),
                Candidates::Files => self.snapshot.files(self.include_ignored, start),
                Candidates::Entries => self.snapshot.entries(self.include_ignored, start),
            },
        }
    }
}

pub struct PathMatchCandidateSetIter<'a> {
    traversal: Traversal<'a>,
}

impl<'a> Iterator for PathMatchCandidateSetIter<'a> {
    type Item = fuzzy::PathMatchCandidate<'a>;
    fn next(&mut self) -> Option<Self::Item> {
        self.traversal.next().map(|entry| fuzzy::PathMatchCandidate {
            is_dir: entry.kind.is_dir(),
            path: &entry.path,
            char_bag: entry.char_bag,
        })
    }
}

impl EventEmitter<Event> for Project {}

impl<P: Into<Arc<RelPath>>> From<(WorktreeId, P)> for ProjectPath {
    fn from((worktree_id, path): (WorktreeId, P)) -> Self {
        Self { worktree_id, path: path.into() }
    }
}

/// ResolvedPath is a path that has been resolved to either a ProjectPath
/// or an AbsPath and that *exists*.
#[derive(Debug, Clone)]
pub enum ResolvedPath {
    ProjectPath { project_path: ProjectPath, is_dir: bool },
    AbsPath { path: String, is_dir: bool },
}

impl ResolvedPath {
    pub fn abs_path(&self) -> Option<&str> {
        match self {
            Self::AbsPath { path, .. } => Some(path),
            Self::ProjectPath { .. } => None,
        }
    }

    pub fn into_abs_path(self) -> Option<String> {
        match self {
            Self::AbsPath { path, .. } => Some(path),
            Self::ProjectPath { .. } => None,
        }
    }

    pub const fn project_path(&self) -> Option<&ProjectPath> {
        match self {
            Self::ProjectPath { project_path, .. } => Some(project_path),
            Self::AbsPath { .. } => None,
        }
    }

    pub const fn is_file(&self) -> bool {
        !self.is_dir()
    }

    const fn is_dir(&self) -> bool {
        match self {
            Self::ProjectPath { is_dir, .. } => *is_dir,
            Self::AbsPath { is_dir, .. } => *is_dir,
        }
    }
}

impl ProjectItem for Buffer {
    fn try_open(project: &Entity<Project>, path: &ProjectPath, cx: &mut App) -> Option<Task<Result<Entity<Self>>>> {
        Some(project.update(cx, |project, cx| project.open_buffer(path.clone(), cx)))
    }

    fn entry_id(&self, _cx: &App) -> Option<ProjectEntryId> {
        File::from_dyn(self.file()).and_then(File::project_entry_id)
    }

    fn project_path(&self, cx: &App) -> Option<ProjectPath> {
        let file = self.file()?;

        (!matches!(file.disk_state(), DiskState::Historic { .. }))
            .then(|| ProjectPath { worktree_id: file.worktree_id(cx), path: Arc::clone(file.path()) })
    }

    fn is_dirty(&self) -> bool {
        self.is_dirty()
    }
}

impl Completion {
    pub fn kind(&self) -> Option<CompletionItemKind> {
        let lsp_completion = self
            .source
            // `lsp_types::CompletionListItemDefaults` has no `kind` field
            .lsp_completion(false)?;
        lsp_completion.kind
    }

    pub fn label(&self) -> Option<String> {
        self.source.lsp_completion(false).map(|lsp_completion| lsp_completion.label.clone())
    }

    pub fn filter_text(&self) -> &str {
        self.source.filter_text().unwrap_or_else(|| self.label.filter_text())
    }

    /// A key that can be used to sort completions when displaying
    /// them to the user.
    pub fn sort_key(&self) -> (usize, &str) {
        const DEFAULT_KIND_KEY: usize = 4;
        let kind_key = self
            .kind()
            .and_then(|lsp_completion_kind| match lsp_completion_kind {
                CompletionItemKind::KEYWORD => Some(0),
                CompletionItemKind::VARIABLE => Some(1),
                CompletionItemKind::CONSTANT => Some(2),
                CompletionItemKind::PROPERTY => Some(3),
                _ => None,
            })
            .unwrap_or(DEFAULT_KIND_KEY);
        (kind_key, self.label.filter_text())
    }

    /// Whether this completion is a snippet.
    pub fn is_snippet_kind(&self) -> bool {
        matches!(
            &self.source,
            CompletionSource::Lsp { lsp_completion, .. }
            if lsp_completion.kind == Some(CompletionItemKind::SNIPPET)
        )
    }

    /// Whether this completion is a snippet or snippet-style LSP completion.
    pub fn is_snippet(&self) -> bool {
        self.source
            // `lsp_types::CompletionListItemDefaults` has `insert_text_format` field
            .lsp_completion(true)
            .is_some_and(|lsp_completion| {
                lsp_completion.insert_text_format == Some(lsp_types::InsertTextFormat::SNIPPET)
            })
    }

    /// Returns the corresponding color for this completion.
    ///
    /// Will return `None` if this completion's kind is not [`CompletionItemKind::COLOR`].
    pub fn color(&self) -> Option<Hsla> {
        // `lsp_types::CompletionListItemDefaults` has no `kind` field
        let lsp_completion = self.source.lsp_completion(false)?;
        if lsp_completion.kind? == CompletionItemKind::COLOR {
            return color_extractor::extract_color(&lsp_completion);
        }
        None
    }
}

fn library_read_only_error() -> anyhow::Error {
    anyhow!("External library sources are read-only")
}

#[cfg(test)]
mod tests {
    use std::hash::BuildHasher as _;
    use std::hash::RandomState;

    use super::*;

    #[test]
    fn document_color_hash_agrees_with_equality_on_signed_zero() {
        let color = |red, green, blue, alpha| DocumentColor {
            lsp_range: lsp_types::Range::default(),
            color: lsp_types::Color { red, green, blue, alpha },
            resolved: false,
            color_presentations: Vec::new(),
        };
        let positive = color(0.0, 0.0, 0.0, 0.0);
        let hasher = RandomState::new();
        for negated in [
            color(-0.0, 0.0, 0.0, 0.0),
            color(0.0, -0.0, 0.0, 0.0),
            color(0.0, 0.0, -0.0, 0.0),
            color(0.0, 0.0, 0.0, -0.0),
        ] {
            assert!(positive == negated);
            assert_eq!(hasher.hash_one(&positive), hasher.hash_one(&negated));
        }
    }
}
