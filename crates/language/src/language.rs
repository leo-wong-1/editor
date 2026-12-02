//! The `language` crate provides a large chunk of ed's language-related
//! features (the other big contributors being project and lsp crates that revolve around LSP features).
//! Namely, this crate:
//! - Provides [`Language`] and [`LanguageRegistry`], and reads a buffer's syntax (highlights, strings and comments, brackets) from the in-tree lexer.
//! - Exposes [`LanguageConfig`] that describes how constructs (like brackets or line comments) should be handled by the editor for a source file of a particular language.
//!
//! Notably we do *not* assign a single language to a single file; in real world a single file can consist of multiple programming languages - HTML is a good example of that - and `language` crate tends to reflect that status quo in its API.
use std::fmt;
use std::fmt::Formatter;
use std::hash::Hasher;
mod available_languages;
mod buffer;
mod char_classifier;
mod code_label;
mod comment_keywords;
mod diagnostic;
mod diagnostic_set;
mod file;
mod highlight_map;
mod language_config;
mod language_name;
mod language_registry;
mod lexer_tokens;

pub mod language_settings;
mod library;
mod lsp_adapter_delegate;
mod manifest;
mod outline;
mod server_status;
mod task_context;
mod test_code;
mod text_diff;
mod worktree_id;

use std::fmt::Debug;
use std::hash::Hash;
use std::mem;
use std::ops::Range;
use std::str;
use std::sync::Arc;
use std::sync::LazyLock;

use anyhow::Result;
use async_trait::async_trait;
pub use available_languages::AvailableLanguage;
pub use available_languages::LanguageLoader;
pub use available_languages::LoadedLanguage;
pub use buffer::AutoIndentExclusion;
pub use buffer::AutoindentMode;
pub use buffer::BracketMatch;
pub use buffer::Buffer;
pub use buffer::BufferChunks;
pub use buffer::BufferEvent;
pub use buffer::BufferRow;
pub use buffer::BufferSnapshot;
pub use buffer::Capability;
pub use buffer::Chunk;
pub use buffer::CursorShape;
pub use buffer::Diff;
pub use buffer::EditedBufferSnapshot;
pub use buffer::IndentKind;
pub use buffer::IndentSize;
pub use buffer::LanguageAwareStyling;
pub use buffer::WordsQuery;
pub use buffer::row_chunk;
pub use char_classifier::CharClassifier;
pub use char_classifier::CharKind;
pub use char_classifier::CharScopeContext;
pub use code_label::CodeLabel;
pub use code_label::CodeLabelBuilder;
pub use code_label::Symbol;
pub use code_label::SymbolKind;
pub use diagnostic::Diagnostic;
pub use diagnostic::DiagnosticMessage;
pub use diagnostic::DiagnosticSourceKind;
pub use diagnostic::RelatedInformation;
pub use diagnostic::RelatedLocation;
pub use diagnostic_set::DiagnosticEntry;
pub use diagnostic_set::DiagnosticEntryRef;
pub use file::DiskState;
pub use file::File;
pub use file::LocalFile;
use gpui::App;
use gpui::AsyncApp;
use gpui::Entity;
use gpui_shared_string::SharedString;
pub use highlight_map::HighlightId;
use highlight_map::HighlightMap;
pub use language_config::BlockCommentConfig;
pub use language_config::BracketPair;
pub use language_config::BracketPairConfig;
pub use language_config::DecreaseIndentConfig;
pub use language_config::LanguageConfig;
pub use language_config::LanguageConfigOverride;
pub use language_config::LanguageMatcher;
pub use language_config::OrderedListConfig;
use language_config::Override;
pub use language_config::TaskListConfig;
pub use language_config::WrapCharactersConfig;
pub use language_name::LanguageId;
pub use language_name::LanguageName;
pub use language_registry::LanguageRegistry;
pub use library::LibraryProvider;
pub use library::LibraryRoot;
use lsp::LanguageServerBinary;
use lsp::LanguageServerId;
use lsp::LanguageServerName;
pub use lsp_adapter_delegate::LspAdapterDelegate;
use lsp_types::CodeActionKind;
use lsp_types::InitializeParams;
use lsp_types::Uri;
pub use manifest::ManifestDelegate;
pub use manifest::ManifestName;
pub use manifest::ManifestProvider;
pub use manifest::ManifestQuery;
pub use outline::Outline;
pub use outline::OutlineItem;
pub use outline::highlight_ranges_from_text;
use regex::Regex;
use rope::PointUtf16;
use rope::Unclipped;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use serde_json::Value;
pub use server_status::BinaryStatus;
pub use server_status::LanguageServerStatusUpdate;
pub use server_status::ServerHealth;
pub use task_context::ContextProvider;
pub use task_context::FoundRunnable;
pub use task_context::RunContext;
pub use test_code::is_test_path;
use text::Anchor;
pub use text_diff::DiffOptions;
pub use text_diff::line_diff;
pub use text_diff::text_diff;
pub use text_diff::text_diff_with_options;
pub use text_diff::unified_diff_with_offsets;
pub use text_diff::word_diff_ranges;
pub use worktree_id::WorktreeId;

pub use crate::diagnostic_set::DiagnosticSet;
pub use crate::language_settings::IndentGuideSettings;

/// A shared grammar for plain text, exposed for reuse by downstream crates.
pub static PLAIN_TEXT: LazyLock<Arc<Language>> = LazyLock::new(|| {
    Arc::new(Language::new(LanguageConfig {
        name: "Plain Text".into(),
        autoclose_before: ")]}".into(),
        matcher: (LanguageMatcher { path_suffixes: vec![SharedString::new_static("txt")], first_line_pattern: None })
            .into(),
        brackets: BracketPairConfig {
            pairs: vec![
                BracketPair { start: "(".to_owned(), end: ")".to_owned(), close: true, surround: true, newline: false },
                BracketPair { start: "[".to_owned(), end: "]".to_owned(), close: true, surround: true, newline: false },
                BracketPair { start: "{".to_owned(), end: "}".to_owned(), close: true, surround: true, newline: false },
                BracketPair {
                    start: "\"".to_owned(),
                    end: "\"".to_owned(),
                    close: true,
                    surround: true,
                    newline: false,
                },
                BracketPair { start: "'".to_owned(), end: "'".to_owned(), close: true, surround: true, newline: false },
            ],
            disabled_scopes_by_bracket_ix: Vec::default(),
        },
        ..Default::default()
    }))
});

pub const fn lsp_to_symbol_kind(kind: lsp_types::SymbolKind) -> SymbolKind {
    match kind {
        lsp_types::SymbolKind::FILE => SymbolKind::File,
        lsp_types::SymbolKind::MODULE => SymbolKind::Module,
        lsp_types::SymbolKind::NAMESPACE => SymbolKind::Namespace,
        lsp_types::SymbolKind::PACKAGE => SymbolKind::Package,
        lsp_types::SymbolKind::CLASS => SymbolKind::Class,
        lsp_types::SymbolKind::METHOD => SymbolKind::Method,
        lsp_types::SymbolKind::PROPERTY => SymbolKind::Property,
        lsp_types::SymbolKind::FIELD => SymbolKind::Field,
        lsp_types::SymbolKind::CONSTRUCTOR => SymbolKind::Constructor,
        lsp_types::SymbolKind::ENUM => SymbolKind::Enum,
        lsp_types::SymbolKind::INTERFACE => SymbolKind::Interface,
        lsp_types::SymbolKind::FUNCTION => SymbolKind::Function,
        lsp_types::SymbolKind::VARIABLE => SymbolKind::Variable,
        lsp_types::SymbolKind::CONSTANT => SymbolKind::Constant,
        lsp_types::SymbolKind::STRING => SymbolKind::String,
        lsp_types::SymbolKind::NUMBER => SymbolKind::Number,
        lsp_types::SymbolKind::BOOLEAN => SymbolKind::Boolean,
        lsp_types::SymbolKind::ARRAY => SymbolKind::Array,
        lsp_types::SymbolKind::OBJECT => SymbolKind::Object,
        lsp_types::SymbolKind::KEY => SymbolKind::Key,
        lsp_types::SymbolKind::NULL => SymbolKind::Null,
        lsp_types::SymbolKind::ENUM_MEMBER => SymbolKind::EnumMember,
        lsp_types::SymbolKind::STRUCT => SymbolKind::Struct,
        lsp_types::SymbolKind::EVENT => SymbolKind::Event,
        lsp_types::SymbolKind::OPERATOR => SymbolKind::Operator,
        lsp_types::SymbolKind::TYPE_PARAMETER => SymbolKind::TypeParameter,
        _ => SymbolKind::Null,
    }
}

/// Commands that the client (editor) handles locally rather than forwarding
/// to the language server. Servers embed these in code lens and code action
/// responses when they want the editor to perform a well-known UI action.
#[derive(Debug, Clone)]
pub enum ClientCommand {
    /// Open a location list (references panel / peek view).
    ShowLocations,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Location {
    pub buffer: Entity<Buffer>,
    pub range: Range<Anchor>,
}

/// Context provided to LSP adapters when a user responds to a ShowMessageRequest prompt.
/// This allows adapters to intercept preference selections (like "Always" or "Never")
/// and potentially persist them to ed's settings.
#[derive(Debug, Clone)]
pub struct PromptResponseContext {
    /// The original message shown to the user.
    pub message: String,
    /// The action (button) the user selected.
    pub selected_action: lsp_types::MessageActionItem,
}

/// Represents a Language Server, with certain cached sync properties.
/// Uses [`LspAdapter`] under the hood, but calls all 'static' methods
/// once at startup, and caches the results.
pub struct CachedLspAdapter {
    pub name: LanguageServerName,
    pub disk_based_diagnostic_sources: Vec<String>,
    pub disk_based_diagnostics_progress_token: Option<String>,
    language_ids: FxHashMap<LanguageName, String>,
    pub adapter: Arc<dyn LspAdapter>,
}

impl Debug for CachedLspAdapter {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("CachedLspAdapter")
            .field("name", &self.name)
            .field("disk_based_diagnostic_sources", &self.disk_based_diagnostic_sources)
            .field("disk_based_diagnostics_progress_token", &self.disk_based_diagnostics_progress_token)
            .field("language_ids", &self.language_ids)
            .finish_non_exhaustive()
    }
}

impl CachedLspAdapter {
    fn new(adapter: Arc<dyn LspAdapter>) -> Arc<Self> {
        let name = adapter.name();
        let disk_based_diagnostic_sources = adapter.disk_based_diagnostic_sources();
        let disk_based_diagnostics_progress_token = adapter.disk_based_diagnostics_progress_token();
        let language_ids = adapter.language_ids();

        Arc::new(CachedLspAdapter {
            name,
            disk_based_diagnostic_sources,
            disk_based_diagnostics_progress_token,
            language_ids,
            adapter,
        })
    }

    pub fn name(&self) -> LanguageServerName {
        self.adapter.name()
    }

    pub async fn find_binary(&self, delegate: &Arc<LspAdapterDelegate>, cx: &AsyncApp) -> Result<LanguageServerBinary> {
        self.adapter.find_binary(delegate, cx).await
    }

    pub fn code_action_kinds(&self) -> Option<Vec<CodeActionKind>> {
        self.adapter.code_action_kinds()
    }

    pub fn process_diagnostics(&self, params: &mut lsp_types::PublishDiagnosticsParams, server_id: LanguageServerId) {
        self.adapter.process_diagnostics(params, server_id);
    }

    pub fn diagnostic_message_to_markdown(&self, message: &str) -> Option<String> {
        self.adapter.diagnostic_message_to_markdown(message)
    }

    pub async fn process_completions(&self, completion_items: &mut [lsp_types::CompletionItem]) {
        self.adapter.process_completions(completion_items).await;
    }

    pub async fn labels_for_completions(
        &self,
        completion_items: &[lsp_types::CompletionItem],
        language: &Arc<Language>,
    ) -> Result<Vec<Option<CodeLabel>>> {
        Arc::clone(&self.adapter).labels_for_completions(completion_items, language).await
    }

    pub async fn labels_for_symbols(
        &self,
        symbols: &[Symbol],
        language: &Arc<Language>,
    ) -> Result<Vec<Option<CodeLabel>>> {
        Arc::clone(&self.adapter).labels_for_symbols(symbols, language).await
    }

    pub fn language_id(&self, language_name: &LanguageName) -> String {
        self.language_ids.get(language_name).cloned().unwrap_or_else(|| language_name.lsp_id())
    }

    pub fn process_prompt_response(&self, context: &PromptResponseContext, cx: &mut AsyncApp) {
        self.adapter.process_prompt_response(context, cx);
    }
}

/// Error from [`LspAdapter::find_binary`] when the server's binary isn't installed.
/// Reported as [`BinaryStatus::NotInstalled`] instead of a failure.
#[derive(Debug)]
pub struct ServerNotInstalled(pub String);

impl fmt::Display for ServerNotInstalled {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ServerNotInstalled {}

// async_trait marks its boxed futures `#[must_use]`
#[allow(clippy::double_must_use)]
#[async_trait(?Send)]
pub trait LspAdapter: 'static + Send + Sync {
    fn name(&self) -> LanguageServerName;

    /// Locates the language server binary installed by the user (on `PATH` or in the
    /// project). Language servers are never installed by the editor,
    /// so returning `None` means the server is not available.
    async fn check_if_user_installed(
        &self,
        _delegate: &Arc<LspAdapterDelegate>,
        _cx: &AsyncApp,
    ) -> Option<LanguageServerBinary> {
        None
    }

    /// The executable [`Self::check_if_user_installed`] looks for, named in the error
    /// when the server is not installed.
    fn binary_name(&self) -> String {
        self.name().0.to_string()
    }

    /// Finds the binary to start the server with. Adapters override this instead of
    /// [`Self::check_if_user_installed`] to explain why the server can't start.
    async fn find_binary(&self, delegate: &Arc<LspAdapterDelegate>, cx: &AsyncApp) -> Result<LanguageServerBinary> {
        self.check_if_user_installed(delegate, cx).await.ok_or_else(|| {
            ServerNotInstalled(format!(
                "language server {} is not installed: `{}` was not found on your PATH",
                self.name(),
                self.binary_name(),
            ))
            .into()
        })
    }

    fn process_diagnostics(&self, _: &mut lsp_types::PublishDiagnosticsParams, _: LanguageServerId) {}

    /// Post-processes completions provided by the language server.
    async fn process_completions(&self, _: &mut [lsp_types::CompletionItem]) {}

    fn diagnostic_message_to_markdown(&self, _message: &str) -> Option<String> {
        None
    }

    /// Opt-in fallback for when the server finds no definition for `word`: the
    /// workspace symbol whose name ends with the returned label (its last
    /// space-separated part) is taken as the definition.
    fn definition_symbol_label(&self, _word: &str) -> Option<String> {
        None
    }

    async fn labels_for_completions(
        self: Arc<Self>,
        completions: &[lsp_types::CompletionItem],
        language: &Arc<Language>,
    ) -> Result<Vec<Option<CodeLabel>>> {
        let mut labels = Vec::new();
        for (ix, completion) in completions.iter().enumerate() {
            let label = self.label_for_completion(completion, language).await;
            if let Some(label) = label {
                labels.resize(ix + 1, None);
                *labels.last_mut().expect("labels were just pushed") = Some(label);
            }
        }
        Ok(labels)
    }

    async fn label_for_completion(&self, _: &lsp_types::CompletionItem, _: &Arc<Language>) -> Option<CodeLabel> {
        None
    }

    async fn labels_for_symbols(
        self: Arc<Self>,
        symbols: &[Symbol],
        language: &Arc<Language>,
    ) -> Result<Vec<Option<CodeLabel>>> {
        let mut labels = Vec::new();
        for (ix, symbol) in symbols.iter().enumerate() {
            let label = self.label_for_symbol(symbol, language).await;
            if let Some(label) = label {
                labels.resize(ix + 1, None);
                *labels.last_mut().expect("labels were just pushed") = Some(label);
            }
        }
        Ok(labels)
    }

    async fn label_for_symbol(&self, _symbol: &Symbol, _language: &Arc<Language>) -> Option<CodeLabel> {
        None
    }

    /// Returns initialization options that are going to be sent to a LSP server as a part of [`lsp_types::InitializeParams`]
    async fn initialization_options(
        self: Arc<Self>,
        _: &Arc<LspAdapterDelegate>,
        _cx: &mut AsyncApp,
    ) -> Result<Option<Value>> {
        Ok(None)
    }

    async fn workspace_configuration(
        self: Arc<Self>,
        _: &Arc<LspAdapterDelegate>,
        _: Option<Uri>,
        _cx: &mut AsyncApp,
    ) -> Result<Value> {
        Ok(serde_json::json!({}))
    }

    async fn additional_initialization_options(
        self: Arc<Self>,
        _target_language_server_id: LanguageServerName,
        _: &Arc<LspAdapterDelegate>,
    ) -> Result<Option<Value>> {
        Ok(None)
    }

    async fn additional_workspace_configuration(
        self: Arc<Self>,
        _target_language_server_id: LanguageServerName,
        _: &Arc<LspAdapterDelegate>,
        _cx: &mut AsyncApp,
    ) -> Result<Option<Value>> {
        Ok(None)
    }

    /// Returns a list of code actions supported by a given LspAdapter
    fn code_action_kinds(&self) -> Option<Vec<CodeActionKind>> {
        None
    }

    fn disk_based_diagnostic_sources(&self) -> Vec<String> {
        Vec::default()
    }

    fn disk_based_diagnostics_progress_token(&self) -> Option<String> {
        None
    }

    fn language_ids(&self) -> FxHashMap<LanguageName, String> {
        FxHashMap::default()
    }

    /// Support custom initialize params.
    fn prepare_initialize_params(&self, original: InitializeParams, _: &App) -> Result<InitializeParams> {
        Ok(original)
    }

    fn client_command(&self, _command_name: &str, _arguments: &[Value]) -> Option<ClientCommand> {
        None
    }

    /// Called when a user responds to a ShowMessageRequest from this language server.
    /// This allows adapters to intercept preference selections (like "Always" or "Never")
    /// for settings that should be persisted to ed's settings file.
    fn process_prompt_response(&self, _context: &PromptResponseContext, _cx: &mut AsyncApp) {}
}

/// Represents a language for the given range. Some languages (e.g. HTML)
/// interleave several languages together, thus a single buffer might actually contain
/// several nested scopes.
#[derive(Clone, Debug)]
pub struct LanguageScope {
    language: Arc<Language>,
    /// The scope the location is in that the language can configure: `string`, `comment` or `element`.
    override_name: Option<&'static str>,
}

pub struct Language {
    pub(crate) id: LanguageId,
    pub(crate) config: LanguageConfig,
    pub(crate) context_provider: Option<Arc<dyn ContextProvider>>,
    pub(crate) manifest_name: Option<ManifestName>,
}

impl Language {
    pub fn new(config: LanguageConfig) -> Self {
        Self::new_with_id(LanguageId::new(), config)
    }

    pub const fn id(&self) -> LanguageId {
        self.id
    }

    /// Each bracket's `not_in` scopes become the list of brackets its scope's override disables.
    fn new_with_id(id: LanguageId, mut config: LanguageConfig) -> Self {
        let disabled_scopes = mem::take(&mut config.brackets.disabled_scopes_by_bracket_ix);
        for (ix, scopes) in disabled_scopes.into_iter().enumerate() {
            for scope in scopes {
                config.overrides.entry(scope).or_default().disabled_bracket_ixs.push(ix as u16);
            }
        }
        Self { id, config, context_provider: None, manifest_name: None }
    }

    pub fn with_context_provider(mut self, provider: Option<Arc<dyn ContextProvider>>) -> Self {
        self.context_provider = provider;
        self
    }

    fn with_manifest(mut self, name: Option<ManifestName>) -> Self {
        self.manifest_name = name;
        self
    }

    pub fn name(&self) -> LanguageName {
        self.config.name.clone()
    }
    pub const fn manifest(&self) -> Option<&ManifestName> {
        self.manifest_name.as_ref()
    }

    pub fn code_fence_block_name(&self) -> Arc<str> {
        self.config.code_fence_block_name.clone().unwrap_or_else(|| self.config.name.as_ref().to_lowercase().into())
    }

    pub fn context_provider(&self) -> Option<Arc<dyn ContextProvider>> {
        self.context_provider.clone()
    }

    /// Whether a lexer grammar reads this language.
    pub fn has_grammar(&self) -> bool {
        lexer::grammar(self.config.name.as_ref()).is_some()
    }

    /// The highlights of `text` as this language's lexer grammar reads it on
    /// its own, within `range` and relative to its start.
    pub fn highlight_text(
        &self,
        text: &str,
        range: Range<usize>,
    ) -> impl Iterator<Item = (Range<usize>, HighlightId)> + use<> {
        let grammar = lexer::grammar(self.config.name.as_ref());
        let runs = grammar.map(|grammar| lexer_tokens::Tokens::new(grammar, text).highlight_runs(range.clone()));
        runs.unwrap_or_default().into_iter().map(move |(run, id)| (run.start - range.start..run.end - range.start, id))
    }

    pub fn path_suffixes(&self) -> &[SharedString] {
        &self.config.matcher.path_suffixes
    }

    pub fn should_autoclose_before(&self, c: char) -> bool {
        c.is_whitespace() || self.config.autoclose_before.contains(c)
    }

    pub fn default_scope(self: &Arc<Self>) -> LanguageScope {
        LanguageScope { language: Arc::clone(self), override_name: None }
    }

    pub fn lsp_id(&self) -> String {
        self.config.name.lsp_id()
    }

    /// The scope at an offset the lexer found in or at an end of the given
    /// tokens (the class, and whether the offset is strictly inside): that of
    /// the first one that applies there. A comment and markup text apply at
    /// their ends too, a string only inside.
    fn class_scope(self: &Arc<Self>, classes: impl IntoIterator<Item = (lexer::Class, bool)>) -> LanguageScope {
        let override_name = classes.into_iter().find_map(|(class, inside)| match class {
            lexer::Class::Code => None,
            lexer::Class::String => inside.then_some("string"),
            lexer::Class::Comment => Some("comment"),
            lexer::Class::Text => self.config.overrides.contains_key("element").then_some("element"),
        });
        LanguageScope { language: Arc::clone(self), override_name }
    }

    pub fn snippet_scope_id(&self) -> String {
        self.config.name.snippet_scope_id()
    }

    pub const fn config(&self) -> &LanguageConfig {
        &self.config
    }
}

/// The highlight the theme gives a capture name.
pub fn highlight_id_for_name(name: &str) -> Option<HighlightId> {
    theme::theme().syntax().highlight_id(name).map(HighlightId::new)
}

/// Maps captures to the theme's highlight ids, which are the same in both appearances.
fn build_highlight_map(capture_names: &[&str]) -> HighlightMap {
    let theme = theme::theme().syntax();
    HighlightMap::from_ids(
        capture_names.iter().map(|capture_name| theme.highlight_id(capture_name).map(HighlightId::new)),
    )
}

impl LanguageScope {
    pub fn path_suffixes(&self) -> &[SharedString] {
        self.language.path_suffixes()
    }

    pub fn language_name(&self) -> LanguageName {
        self.language.config.name.clone()
    }

    /// Returns line prefix that is inserted in e.g. line continuations or
    /// in `toggle comments` action.
    pub fn line_comment_prefixes(&self) -> &[Arc<str>] {
        Override::as_option(self.config_override().map(|o| &o.line_comments), Some(&self.language.config.line_comments))
            .map_or([].as_slice(), |e| e.as_slice())
    }

    /// Config for block comments for this language.
    pub fn block_comment(&self) -> Option<&BlockCommentConfig> {
        Override::as_option(
            self.config_override().map(|o| &o.block_comment),
            self.language.config.block_comment.as_ref(),
        )
    }

    /// Config for documentation-style block comments for this language.
    pub fn documentation_comment(&self) -> Option<&BlockCommentConfig> {
        self.language.config.documentation_comment.as_ref()
    }

    /// Returns list markers that are inserted unchanged on newline (e.g., `- `, `* `, `+ `).
    pub fn unordered_list(&self) -> &[Arc<str>] {
        &self.language.config.unordered_list
    }

    /// Returns configuration for ordered lists with auto-incrementing numbers (e.g., `1. ` becomes `2. `).
    pub fn ordered_list(&self) -> &[OrderedListConfig] {
        &self.language.config.ordered_list
    }

    /// Returns configuration for task list continuation, if any (e.g., `- [x] ` continues as `- [ ] `).
    pub fn task_list(&self) -> Option<&TaskListConfig> {
        self.language.config.task_list.as_ref()
    }

    /// Returns additional regex patterns that act as prefix markers for creating
    /// boundaries during rewrapping.
    ///
    /// By default, ed treats as paragraph and comment prefixes as boundaries.
    pub fn rewrap_prefixes(&self) -> &[Regex] {
        &self.language.config.rewrap_prefixes
    }

    /// Returns a list of language-specific word characters.
    ///
    /// By default, ed treats alphanumeric characters (and '_') as word characters for
    /// the purpose of actions like 'move to next word end` or whole-word search.
    /// It additionally accounts for language's additional word characters.
    fn word_characters(&self) -> Option<&FxHashSet<char>> {
        Override::as_option(
            self.config_override().map(|o| &o.word_characters),
            Some(&self.language.config.word_characters),
        )
    }

    /// Returns a list of language-specific characters that are considered part of
    /// a completion query.
    fn completion_query_characters(&self) -> Option<&FxHashSet<char>> {
        Override::as_option(
            self.config_override().map(|o| &o.completion_query_characters),
            Some(&self.language.config.completion_query_characters),
        )
    }

    /// Returns a list of language-specific characters that are considered part of
    /// identifiers during linked editing operations.
    fn linked_edit_characters(&self) -> Option<&FxHashSet<char>> {
        Override::as_option(
            self.config_override().map(|o| &o.linked_edit_characters),
            Some(&self.language.config.linked_edit_characters),
        )
    }

    /// Returns whether to prefer snippet `label` over `new_text` to replace text when
    /// completion is accepted.
    ///
    /// In cases like when cursor is in string or renaming existing function,
    /// you don't want to expand function signature instead just want function name
    /// to replace existing one.
    pub fn prefers_label_for_snippet_in_completion(&self) -> bool {
        self.config_override().and_then(|o| o.prefer_label_for_snippet).unwrap_or(false)
    }

    /// Returns a list of bracket pairs for a given language with an additional
    /// piece of information about whether the particular bracket pair is currently active for a given language.
    pub fn brackets(&self) -> impl Iterator<Item = (&BracketPair, bool)> {
        let mut disabled_ids = self.config_override().map_or(&[] as &[u16], |o| o.disabled_bracket_ixs.as_slice());
        self.language.config.brackets.pairs.iter().enumerate().map(move |(ix, bracket)| {
            let is_enabled = disabled_ids.first().is_none_or(|next_disabled_ix| ix != *next_disabled_ix as usize);
            if !is_enabled {
                disabled_ids = &disabled_ids[1..];
            }
            (bracket, is_enabled)
        })
    }

    pub fn should_autoclose_before(&self, c: char) -> bool {
        c.is_whitespace() || self.language.config.autoclose_before.contains(c)
    }

    pub const fn override_name(&self) -> Option<&str> {
        self.override_name
    }

    fn config_override(&self) -> Option<&LanguageConfigOverride> {
        self.language.config.overrides.get(self.override_name?)
    }
}

impl Hash for Language {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id.hash(state);
    }
}

impl PartialEq for Language {
    fn eq(&self, other: &Self) -> bool {
        self.id.eq(&other.id)
    }
}

impl Eq for Language {}

impl Debug for Language {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Language").field("name", &self.config.name).finish()
    }
}

pub trait CodeLabelExt {
    fn fallback_for_completion(item: &lsp_types::CompletionItem, language: Option<&Language>) -> CodeLabel;
}

impl CodeLabelExt for CodeLabel {
    fn fallback_for_completion(item: &lsp_types::CompletionItem, language: Option<&Language>) -> CodeLabel {
        let highlight_id = item.kind.and_then(|kind| {
            language?;
            use lsp_types::CompletionItemKind as Kind;
            match kind {
                Kind::CLASS => highlight_id_for_name("type"),
                Kind::CONSTANT => highlight_id_for_name("constant"),
                Kind::CONSTRUCTOR => highlight_id_for_name("constructor"),
                Kind::ENUM => highlight_id_for_name("enum").or_else(|| highlight_id_for_name("type")),
                Kind::ENUM_MEMBER => highlight_id_for_name("variant").or_else(|| highlight_id_for_name("property")),
                Kind::FIELD => highlight_id_for_name("property"),
                Kind::FUNCTION => highlight_id_for_name("function"),
                Kind::INTERFACE => highlight_id_for_name("type"),
                Kind::METHOD => highlight_id_for_name("function.method").or_else(|| highlight_id_for_name("function")),
                Kind::OPERATOR => highlight_id_for_name("operator"),
                Kind::PROPERTY => highlight_id_for_name("property"),
                Kind::STRUCT => highlight_id_for_name("type"),
                Kind::VARIABLE => highlight_id_for_name("variable"),
                Kind::KEYWORD => highlight_id_for_name("keyword"),
                _ => None,
            }
        });

        let label = &item.label;
        let label_length = label.len();
        let runs = highlight_id.map_or_default(|highlight_id| vec![(0..label_length, highlight_id)]);
        let text = if let Some(detail) = item.detail.as_deref().filter(|detail| detail != label) {
            format!("{label} {detail}")
        } else if let Some(description) = item
            .label_details
            .as_ref()
            .and_then(|label_details| label_details.description.as_deref())
            .filter(|description| description != label)
        {
            format!("{label} {description}")
        } else {
            label.clone()
        };
        let filter_range = item
            .filter_text
            .as_deref()
            .and_then(|filter| text.find(filter).map(|ix| ix..ix + filter.len()))
            .unwrap_or(0..label_length);
        CodeLabel { text, runs, filter_range }
    }
}

pub const fn point_to_lsp(point: PointUtf16) -> lsp_types::Position {
    lsp_types::Position::new(point.row, point.column)
}

pub const fn point_from_lsp(point: lsp_types::Position) -> Unclipped<PointUtf16> {
    Unclipped(PointUtf16::new(point.line, point.character))
}

pub fn range_to_lsp(range: Range<PointUtf16>) -> Result<lsp_types::Range> {
    anyhow::ensure!(
        range.start <= range.end,
        "Inverted range provided to an LSP request: {:?}-{:?}",
        range.start,
        range.end
    );
    Ok(lsp_types::Range { start: point_to_lsp(range.start), end: point_to_lsp(range.end) })
}

pub fn range_from_lsp(range: lsp_types::Range) -> Range<Unclipped<PointUtf16>> {
    let mut start = point_from_lsp(range.start);
    let mut end = point_from_lsp(range.end);
    if start > end {
        // Not logged: completions produce enough of these to hang the main thread on log writes (#36223).
        mem::swap(&mut start, &mut end);
    }
    start..end
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use anyhow::Context as _;
    use lexer::Class;

    use super::BracketPair;
    use super::BracketPairConfig;
    use super::Language;
    use super::LanguageConfig;
    use super::LanguageConfigOverride;
    use super::LanguageName;
    use super::ServerNotInstalled;
    use super::build_highlight_map;
    use super::highlight_id_for_name;
    use super::highlight_map::CaptureId;

    #[test]
    fn build_highlight_map_resolves_captures_against_the_theme() {
        let syntax = theme::theme().syntax();
        let map = build_highlight_map(&["keyword", "string.escape.unicode", "no_such_capture"]);
        let name = |capture| syntax.get_capture_name(map.get(CaptureId(capture))?);
        assert_eq!(name(0), Some("keyword"));
        // Falls back to the closest parent capture the theme styles.
        assert_eq!(name(1), Some("string.escape"));
        assert_eq!(name(2), None);
        assert_eq!(name(3), None);
    }

    fn language(name: &str, quote_not_in: &[&str], overrides: &[&str]) -> Arc<Language> {
        let quote = BracketPair { start: "\"".into(), end: "\"".into(), close: true, surround: true, newline: false };
        Arc::new(Language::new(LanguageConfig {
            name: LanguageName::new(name),
            brackets: BracketPairConfig {
                pairs: vec![quote],
                disabled_scopes_by_bracket_ix: vec![quote_not_in.iter().map(|scope| (*scope).to_owned()).collect()],
            },
            overrides: overrides.iter().map(|name| ((*name).to_owned(), LanguageConfigOverride::default())).collect(),
            ..LanguageConfig::default()
        }))
    }

    #[test]
    fn class_scope_selects_the_override_that_disables_brackets() {
        let rust = language("Rust", &["string"], &[]);
        assert_eq!(rust.config().overrides["string"].disabled_bracket_ixs, [0]);
        let scope = |classes: &[(Class, bool)]| rust.class_scope(classes.iter().copied());
        let closes_quote = |classes: &[(Class, bool)]| scope(classes).brackets().any(|(_, enabled)| enabled);

        assert_eq!(scope(&[]).override_name(), None);
        assert_eq!(scope(&[(Class::Code, true)]).override_name(), None);
        // A string scope is exclusive of its ends, a comment scope inclusive.
        assert_eq!(scope(&[(Class::String, true)]).override_name(), Some("string"));
        assert_eq!(scope(&[(Class::String, false)]).override_name(), None);
        assert_eq!(scope(&[(Class::Comment, false)]).override_name(), Some("comment"));
        assert_eq!(scope(&[(Class::String, false), (Class::Comment, false)]).override_name(), Some("comment"));
        assert!(closes_quote(&[]));
        assert!(!closes_quote(&[(Class::String, true)]));
        assert!(closes_quote(&[(Class::Comment, true)]));

        // Markup text is a scope only for a language that configures `element`.
        assert_eq!(scope(&[(Class::Text, true)]).override_name(), None);
        let tsx = language("TSX", &[], &["element"]);
        assert_eq!(tsx.class_scope([(Class::Text, false)]).override_name(), Some("element"));
    }

    #[test]
    fn highlight_text_is_relative_to_the_range() {
        let rust = language("Rust", &[], &[]);
        assert!(rust.has_grammar());
        let keyword = highlight_id_for_name("keyword").unwrap();
        let source = "let a = fn_b();\nfn c() {}";
        let start = source.find("fn c").unwrap();
        let runs = rust.highlight_text(source, start..source.len()).collect::<Vec<_>>();
        assert_eq!(runs.first(), Some(&(0..2, keyword)));
        assert!(runs.iter().all(|(run, _)| run.end <= source.len() - start));

        let plain = language("No Such Language", &[], &[]);
        assert!(!plain.has_grammar());
        assert_eq!(plain.highlight_text(source, 0..source.len()).count(), 0);
        assert_eq!(highlight_id_for_name("no_such_capture"), None);
    }

    #[test]
    fn server_not_installed_is_recognized_through_anyhow() {
        let error = anyhow::Error::from(ServerNotInstalled("`terraform-ls` was not found".into()));
        assert_eq!(error.to_string(), "`terraform-ls` was not found");
        assert!(error.is::<ServerNotInstalled>());
        assert!(Err::<(), _>(error).context("starting").unwrap_err().is::<ServerNotInstalled>());
        assert!(!anyhow::anyhow!("spawn failed").is::<ServerNotInstalled>());
    }
}
