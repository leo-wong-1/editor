mod bracket_ranges;
pub mod row_chunk;

use std::cell::Cell;
use std::cell::RefCell;
use std::cmp;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::iter;
use std::iter::Peekable;
use std::mem;
use std::num::NonZeroU32;
use std::ops::Deref;
use std::ops::Range;
use std::rc;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use std::vec;

use anyhow::Result;
use async_macos::yield_now;
pub use bracket_ranges::BracketMatch;
use file_content::decode_text;
use fs::MTime;
use futures::channel::oneshot;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::EventEmitter;
use gpui::HighlightStyle;
use gpui::Task;
use language_core::highlight_map::HighlightId;
use lsp::LanguageServerId;
use lsp_types::DiagnosticSeverity;
use rope::ChunkBitmaps;
use rope::Point;
use rope::Rope;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use sum_tree::TreeMap;
use text::Anchor;
use text::Buffer as TextBuffer;
use text::BufferId;
use text::BufferSnapshot as TextBufferSnapshot;
use text::FromAnchor;
use text::LineEnding;
use text::OffsetRangeExt as _;
use text::Subscription;
use text::ToOffset;
use text::ToPoint as _;
use text::Transaction;
use text::TransactionId;
use theme::SyntaxTheme;

use crate::CharClassifier;
use crate::CharKind;
use crate::CharScopeContext;
use crate::DiskState;
use crate::File;
use crate::Language;
use crate::LanguageRegistry;
use crate::LanguageScope;
use crate::Outline;
use crate::PLAIN_TEXT;
use crate::diagnostic_set::DiagnosticEntry;
use crate::diagnostic_set::DiagnosticEntryRef;
use crate::diagnostic_set::DiagnosticSet;
use crate::language_settings::LanguageSettings;
use crate::language_settings::all_language_settings;
use crate::lexer_tokens;
use crate::lexer_tokens::LexerTokens;
use crate::lexer_tokens::Tokens;
use crate::outline::OutlineItem;
use crate::test_code;
use crate::text_diff::text_diff;

/// Indicate whether a [`Buffer`] has permissions to edit.
#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum Capability {
    /// The buffer is a mutable replica.
    ReadWrite,
    /// The buffer is a read-only replica.
    ReadOnly,
}

impl Capability {
    /// Returns `true` if the capability is `ReadWrite`.
    pub const fn editable(self) -> bool {
        matches!(self, Capability::ReadWrite)
    }
}

pub type BufferRow = u32;

/// An in-memory representation of a source code file, including its text,
/// syntax trees, git status, and diagnostics.
pub struct Buffer {
    text: TextBuffer,
    /// Filesystem state, `None` when there is no path.
    file: Option<Arc<dyn File>>,
    /// The mtime of the file when this buffer was last loaded from
    /// or saved to disk.
    saved_mtime: Option<MTime>,
    /// The version vector when this buffer was last loaded from
    /// or saved to disk.
    saved_version: clock::Global,
    preview_version: clock::Global,
    transaction_depth: usize,
    was_dirty_before_starting_transaction: Option<bool>,
    reload_task: Option<Task<Result<()>>>,
    language: Option<Arc<Language>>,
    autoindent_requests: Vec<Arc<AutoindentRequest>>,
    wait_for_autoindent_txs: Vec<oneshot::Sender<Option<clock::Lamport>>>,
    pending_autoindent: Option<Task<()>>,
    language_registry: Option<Arc<LanguageRegistry>>,
    non_text_state_update_count: usize,
    diagnostics: TreeMap<LanguageServerId, DiagnosticSet>,
    completion_triggers: BTreeSet<String>,
    completion_triggers_per_language_server: FxHashMap<LanguageServerId, BTreeSet<String>>,
    capability: Capability,
    has_conflict: bool,
    /// Memoize calls to has_changes_since(saved_version).
    /// The contents of a cell are (self.version, has_changes) at the time of a last call.
    has_unsaved_edits: Cell<(clock::Global, bool)>,
    changed_buffer_sets: Vec<rc::Weak<RefCell<FxHashSet<BufferId>>>>,
    _subscriptions: Vec<gpui::Subscription>,
    settings: Arc<LanguageSettings>,
    syntax_override: Option<&'static str>,
    lexer_tokens: Option<Arc<LexerTokens>>,
}

/// An immutable, cheaply cloneable representation of a fixed
/// state of a buffer.
pub struct BufferSnapshot {
    pub text: text::BufferSnapshot,
    lexer_tokens: Option<Arc<LexerTokens>>,
    language_registry: Option<Arc<LanguageRegistry>>,
    diagnostics: TreeMap<LanguageServerId, DiagnosticSet>,
    language: Option<Arc<Language>>,
    file: Option<Arc<dyn File>>,
    non_text_state_update_count: usize,
    pub capability: Capability,
    settings: Arc<LanguageSettings>,
}

/// The kind and amount of indentation in a particular line. For now,
/// assumes that indentation is all the same character.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct IndentSize {
    /// The number of bytes that comprise the indentation.
    pub len: u32,
    /// The kind of whitespace used for indentation.
    pub kind: IndentKind,
}

/// A whitespace character that's used for indentation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum IndentKind {
    /// An ASCII space character.
    #[default]
    Space,
    /// An ASCII tab character.
    Tab,
}

/// The shape of a selection cursor.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum CursorShape {
    /// A vertical bar.
    #[default]
    Bar,
    /// A block that surrounds the following character.
    Block,
    /// An underline that runs along the following character.
    Underline,
    /// A box drawn around the following character.
    Hollow,
}

/// An event that occurs in a buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BufferEvent {
    /// The buffer was edited.
    Edited,
    /// The buffer's `dirty` bit changed.
    DirtyChanged,
    /// The buffer's line ending changed.
    LineEndingChanged,
    /// The buffer was saved.
    Saved,
    /// The buffer's file was changed on disk.
    FileHandleChanged,
    /// The buffer was reloaded.
    Reloaded,
    /// The buffer is in need of a reload.
    ReloadNeeded,
    /// The buffer's language was changed.
    /// The boolean indicates whether this buffer did not have a language before, but does now.
    LanguageChanged(bool),
    /// The buffer's syntax trees were updated.
    Reparsed,
    /// The buffer's resolved language settings were changed.
    SettingsChanged,
    /// The buffer's diagnostics were updated.
    DiagnosticsUpdated,
    /// The buffer gained or lost editing capabilities.
    CapabilityChanged,
}

/// The auto-indent behavior associated with an editing operation.
/// For some editing operations, each affected line of text has its
/// indentation recomputed. For other operations, the entire block
/// of edited text is adjusted uniformly.
#[derive(Clone, Debug)]
pub enum AutoindentMode {
    /// Indent each line of inserted text.
    EachLine,
    /// Autoindent multiline edits, but only apply syntax-triggered outdents to single-line edits.
    PreserveSingleLine,
    /// Apply the same indentation adjustment to all of the lines
    /// in a given insertion.
    Block {
        /// The original indentation column of the first line of each
        /// insertion, if it has been copied.
        ///
        /// Knowing this makes it possible to preserve the relative indentation
        /// of every line in the insertion from when it was copied.
        ///
        /// If the original indent column is `a`, and the first line of insertion
        /// is then auto-indented to column `b`, then every other line of
        /// the insertion will be auto-indented to column `b - a`.
        original_indent_columns: Vec<Option<u32>>,
    },
}

#[derive(Clone)]
struct AutoindentRequest {
    before_edit: BufferSnapshot,
    entries: Vec<AutoindentRequestEntry>,
    is_block_mode: bool,
    ignore_empty_lines: bool,
}

#[derive(Debug, Clone)]
struct AutoindentRequestEntry {
    /// A range of the buffer whose indentation should be adjusted.
    range: Range<Anchor>,
    /// The row of the edit start in the buffer before the edit was applied.
    /// This is stored here because the anchor in range is created after
    /// the edit, so it cannot be used with the before_edit snapshot.
    old_row: Option<u32>,
    indent_size: IndentSize,
    original_indent_column: Option<u32>,
    only_explicit_outdents: bool,
}

#[derive(Debug)]
struct IndentSuggestion {
    basis_row: u32,
    delta: Ordering,
    within_error: bool,
    explicit_outdent: bool,
}

type HighlightRun = (Range<usize>, HighlightId);

struct HighlightRuns {
    runs: Vec<HighlightRun>,
    ix: usize,
}

/// An iterator that yields chunks of a buffer's text, along with their
/// syntax highlights and diagnostic status.
pub struct BufferChunks<'a> {
    buffer_snapshot: Option<&'a BufferSnapshot>,
    range: Range<usize>,
    chunks: rope::Chunks<'a>,
    diagnostic_endpoints: Option<Peekable<vec::IntoIter<DiagnosticEndpoint>>>,
    error_depth: usize,
    warning_depth: usize,
    information_depth: usize,
    hint_depth: usize,
    unnecessary_depth: usize,
    underline: bool,
    highlights: Option<HighlightRuns>,
}

/// A chunk of a buffer's text, along with its syntax highlight and
/// diagnostic status.
#[derive(Clone, Debug, Default)]
pub struct Chunk<'a> {
    /// The text of the chunk.
    pub text: &'a str,
    /// The syntax highlighting style of the chunk.
    pub syntax_highlight_id: Option<HighlightId>,
    /// The highlight style that has been applied to this chunk in
    /// the editor.
    pub highlight_style: Option<HighlightStyle>,
    /// The severity of diagnostic associated with this chunk, if any.
    pub diagnostic_severity: Option<DiagnosticSeverity>,
    /// A bitset of which characters are tabs in this string.
    pub tabs: u128,
    /// Bitmap of character indices in this chunk.
    pub chars: u128,
    /// Bitmap of newline indices in this chunk.
    pub newlines: u128,
    /// Whether this chunk of text is marked as unnecessary.
    pub is_unnecessary: bool,
    /// Whether this chunk of text was originally a tab character.
    pub is_tab: bool,
    /// Whether this chunk of text was originally an inlay.
    pub is_inlay: bool,
    /// Whether to underline the corresponding text range in the editor.
    pub underline: bool,
}

/// A set of edits to a given version of a buffer, computed asynchronously.
#[derive(Debug, Clone)]
pub struct Diff {
    pub base_version: clock::Global,
    pub line_ending: LineEnding,
    pub edits: Vec<(Range<usize>, Arc<str>)>,
}

#[derive(Debug, Clone, Copy)]
struct DiagnosticEndpoint {
    offset: usize,
    is_start: bool,
    underline: bool,
    severity: DiagnosticSeverity,
    is_unnecessary: bool,
}

/// Which pre-existing line to exclude from auto-indentation when inserting
/// text.
#[derive(Clone, Copy, Debug)]
pub enum AutoIndentExclusion {
    /// Exclude the preceding line when the inserted text starts with a newline.
    PrecedingLine,
    /// Exclude the following line when the inserted text ends with a newline.
    FollowingLine,
}

impl Buffer {
    /// Create a new buffer with the given base text.
    pub fn local<T: Into<String>>(base_text: T, cx: &mut Context<Self>) -> Self {
        Self::build(
            TextBuffer::new(cx.entity_id().as_non_zero_u64().into(), base_text.into()),
            None,
            Capability::ReadWrite,
            cx,
        )
    }

    /// Assign a language to the buffer, blocking for up to 1ms to reparse the buffer, returning the buffer.
    pub fn with_language(mut self, language: Arc<Language>, cx: &mut Context<Self>) -> Self {
        self.set_language(Some(language), cx);
        self
    }

    /// Returns the [`Capability`] of this buffer.
    pub const fn capability(&self) -> Capability {
        self.capability
    }

    /// Whether this buffer can only be read.
    pub const fn read_only(&self) -> bool {
        !self.capability.editable()
    }

    /// Builds a [`Buffer`] with the given underlying [`TextBuffer`], diff base, [`File`] and [`Capability`].
    pub fn build(
        buffer: TextBuffer,
        file: Option<Arc<dyn File>>,
        capability: Capability,
        cx: &mut Context<Self>,
    ) -> Self {
        let saved_mtime = file.as_ref().and_then(|file| file.disk_state().mtime());
        let _snapshot = buffer.snapshot();
        let mut this = Self {
            saved_mtime,
            syntax_override: None,
            lexer_tokens: None,
            saved_version: buffer.version(),
            preview_version: buffer.version(),
            reload_task: None,
            transaction_depth: 0,
            was_dirty_before_starting_transaction: None,
            has_unsaved_edits: Cell::new((buffer.version(), false)),
            text: buffer,
            file,
            capability,
            language_registry: None,
            non_text_state_update_count: 0,
            autoindent_requests: Vec::default(),
            wait_for_autoindent_txs: Vec::default(),
            pending_autoindent: Option::default(),
            language: None,
            diagnostics: TreeMap::default(),
            completion_triggers: BTreeSet::default(),
            completion_triggers_per_language_server: FxHashMap::default(),
            has_conflict: false,
            changed_buffer_sets: Vec::default(),
            _subscriptions: Vec::new(),
            settings: all_language_settings(cx).language(None),
        };
        this.refresh_highlighter(cx);
        this
    }

    /// Returns the settings for the buffer's language.
    pub const fn settings(&self) -> &Arc<LanguageSettings> {
        &self.settings
    }

    /// Returns the settings for the language at the given location.
    pub fn settings_at<D: ToOffset>(&self, position: D, cx: &App) -> Arc<LanguageSettings> {
        let language = self.language_at(position).map(|language| language.name());
        if language.is_none() || language == self.language().map(|language| language.name()) {
            return Arc::clone(&self.settings);
        }
        all_language_settings(cx).language(language.as_ref())
    }

    fn refresh_settings(&mut self, cx: &mut Context<Self>) {
        let settings = all_language_settings(cx).language(self.language().map(|language| language.name()).as_ref());
        if settings != self.settings {
            self.settings = settings;
            self.non_text_state_update_count += 1;
            self.was_changed();
            cx.emit(BufferEvent::SettingsChanged);
            cx.notify();
        }
    }

    /// Retrieve a snapshot of the buffer's current state. This is computationally
    /// cheap, and allows reading from the buffer on a background thread.
    pub fn snapshot(&self) -> BufferSnapshot {
        let text = self.text.snapshot();

        BufferSnapshot {
            text: text.clone(),
            lexer_tokens: self.lexer_tokens.clone(),
            language_registry: self.language_registry.clone(),
            file: self.file.clone(),
            diagnostics: self.diagnostics.clone(),
            language: self.language.clone(),
            non_text_state_update_count: self.non_text_state_update_count,
            capability: self.capability,
            settings: Arc::clone(&self.settings),
        }
    }

    pub fn as_text_snapshot(&self) -> &text::BufferSnapshot {
        &self.text
    }

    /// Retrieve a snapshot of the buffer's raw text, without any
    /// language-related state like the syntax tree or diagnostics.
    pub fn text_snapshot(&self) -> text::BufferSnapshot {
        // todo lw
        self.text.snapshot().clone()
    }

    /// The file associated with the buffer, if any.
    pub fn file(&self) -> Option<&Arc<dyn File>> {
        self.file.as_ref()
    }

    /// The version of the buffer that was last saved or reloaded from disk.
    pub const fn saved_version(&self) -> &clock::Global {
        &self.saved_version
    }

    /// The mtime of the buffer's file when the buffer was last saved or reloaded from disk.
    pub const fn saved_mtime(&self) -> Option<MTime> {
        self.saved_mtime
    }

    /// Assign a language to the buffer.
    pub fn set_language(&mut self, language: Option<Arc<Language>>, cx: &mut Context<Self>) {
        if language == self.language {
            return;
        }
        let old_language = mem::replace(&mut self.language, language);
        self.refresh_highlighter(cx);
        self.refresh_settings(cx);
        self.syntax_changed(cx);
        let has_fresh_language = self.language.is_some() && old_language.is_none_or(|old| old == *PLAIN_TEXT);
        cx.emit(BufferEvent::LanguageChanged(has_fresh_language));
    }

    /// Highlights this buffer with the lexer grammar of the given name (e.g.
    /// "regex") instead of the one for its language or file.
    pub fn set_syntax(&mut self, name: Option<&'static str>, cx: &mut Context<Self>) {
        if self.syntax_override == name {
            return;
        }
        self.syntax_override = name;
        self.refresh_highlighter(cx);
        self.was_changed();
        self.non_text_state_update_count += 1;
        cx.notify();
    }

    /// Picks the lexer grammar: the forced one, the language's, or the one
    /// for the file's name when the language has none.
    fn refresh_highlighter(&mut self, cx: &App) {
        let language = self.language.as_deref();
        let lexer_tokens = if let Some(name) = self.syntax_override {
            lexer::grammar(name).map(LexerTokens::for_grammar)
        } else if let Some(tokens) = LexerTokens::for_language(language) {
            Some(tokens)
        } else {
            // `file_name` (not `path`) so a file opened as its own worktree root
            // still has a name to detect the syntax from.
            let file_name = self.file.as_ref().map(|file| file.file_name(cx));
            lexer_tokens::grammar_for_file(file_name, &self.text).map(LexerTokens::for_grammar)
        };
        // The current tokens, and their cache, stay when the grammar is the same.
        let unchanged = match (&self.lexer_tokens, &lexer_tokens) {
            (Some(old), Some(new)) => {
                std::ptr::eq(old.grammar(), new.grammar()) && old.structural() == new.structural()
            }
            (None, None) => true,
            _ => false,
        };
        if !unchanged {
            self.lexer_tokens = lexer_tokens.map(Arc::new);
        }
    }

    /// Assign a language registry to the buffer. This allows the buffer to retrieve
    /// other languages if parts of the buffer are written in different languages.
    pub fn set_language_registry(&mut self, language_registry: Arc<LanguageRegistry>) {
        self.language_registry = Some(language_registry);
    }

    pub fn language_registry(&self) -> Option<Arc<LanguageRegistry>> {
        self.language_registry.clone()
    }

    /// Assign the line ending type to the buffer.
    pub fn set_line_ending(&mut self, line_ending: LineEnding, cx: &mut Context<Self>) {
        self.text.set_line_ending(line_ending);
        self.was_changed();
        cx.emit(BufferEvent::LineEndingChanged);
    }

    /// Assign the buffer a new [`Capability`].
    pub fn set_capability(&mut self, capability: Capability, cx: &mut Context<Self>) {
        if self.capability != capability {
            self.capability = capability;
            // Multibuffers resnapshot on this, so their per-excerpt edit filter sees the new capability.
            self.non_text_state_update_count += 1;
            self.was_changed();
            cx.emit(BufferEvent::CapabilityChanged);
            cx.notify();
        }
    }

    /// This method is called to signal that the buffer has been saved.
    pub fn did_save(&mut self, version: clock::Global, mtime: Option<MTime>, cx: &mut Context<Self>) {
        self.saved_version.clone_from(&version);
        self.has_unsaved_edits.set((version, false));
        self.has_conflict = false;
        self.saved_mtime = mtime;
        self.was_changed();
        cx.emit(BufferEvent::Saved);
        cx.notify();
    }

    /// Reloads the contents of the buffer from disk.
    pub fn reload(&mut self, cx: &Context<Self>) -> oneshot::Receiver<Option<Transaction>> {
        let (tx, rx) = oneshot::channel();
        let prev_version = self.text.version();

        self.reload_task = Some(cx.spawn(async move |this, cx| {
            let Some((new_mtime, load_bytes_task)) = this.update(cx, |this, cx| {
                let file = this.file.as_ref()?.as_local()?;
                Some((file.disk_state().mtime(), file.load_bytes(cx)))
            })?
            else {
                return Ok(());
            };

            let new_text = decode_text(load_bytes_task.await?)?;

            let diff = this.update(cx, |this, cx| this.diff(new_text, cx))?.await;
            this.update(cx, |this, cx| {
                if this.version() == diff.base_version {
                    this.finalize_last_transaction();
                    this.apply_diff(diff, cx);
                    let transaction = this.finalize_last_transaction().cloned();
                    tx.send(transaction).ok();
                    this.has_conflict = false;
                    this.did_reload(this.version(), this.line_ending(), new_mtime, cx);
                } else {
                    if !diff.edits.is_empty() || this.edits_since::<usize>(&diff.base_version).next().is_some() {
                        this.has_conflict = true;
                    }

                    this.did_reload(prev_version, this.line_ending(), this.saved_mtime, cx);
                }

                this.reload_task.take();
            })
        }));
        rx
    }

    /// This method is called to signal that the buffer has been reloaded.
    fn did_reload(
        &mut self,
        version: clock::Global,
        line_ending: LineEnding,
        mtime: Option<MTime>,
        cx: &mut Context<Self>,
    ) {
        self.saved_version = version;
        self.has_unsaved_edits.set((self.saved_version.clone(), false));
        self.text.set_line_ending(line_ending);
        self.saved_mtime = mtime;
        self.was_changed();
        cx.emit(BufferEvent::Reloaded);
        cx.notify();
    }

    /// Updates the [`File`] backing this buffer. This should be called when
    /// the file has changed or has been deleted.
    pub fn file_updated(&mut self, new_file: Arc<dyn File>, cx: &mut Context<Self>) {
        let was_dirty = self.is_dirty();
        let mut file_changed = false;

        if let Some(old_file) = self.file.as_ref() {
            if new_file.path() != old_file.path() {
                file_changed = true;
            }

            let old_state = old_file.disk_state();
            let new_state = new_file.disk_state();
            if old_state != new_state {
                file_changed = true;
                if !was_dirty && matches!(new_state, DiskState::Present { .. }) {
                    cx.emit(BufferEvent::ReloadNeeded);
                }
            }
        } else {
            file_changed = true;
        }

        let clear_contents = self.file.as_ref().is_some_and(|old_file| {
            clears_on_file_deletion(
                matches!(old_file.disk_state(), DiskState::Present { .. }),
                new_file.disk_state() == DiskState::Deleted,
                was_dirty,
            )
        });
        self.file = Some(new_file);
        if clear_contents && !self.is_empty() {
            // A clean buffer mirrors its file, so a deleted file leaves it empty,
            // like any other external change. Undo brings the text back.
            self.finalize_last_transaction();
            self.edit([(0..self.len(), "")], None, cx);
            self.finalize_last_transaction();
            self.did_reload(self.version(), self.line_ending(), None, cx);
        }
        if file_changed {
            self.refresh_highlighter(cx);
            self.refresh_settings(cx);
            self.was_changed();
            self.non_text_state_update_count += 1;
            if was_dirty != self.is_dirty() {
                cx.emit(BufferEvent::DirtyChanged);
            }
            cx.emit(BufferEvent::FileHandleChanged);
            cx.notify();
        }
    }

    /// The name of the lexer grammar that highlights this buffer, if one does.
    pub fn syntax_name(&self) -> Option<&str> {
        Some(self.lexer_tokens.as_ref()?.grammar().name())
    }

    /// Returns the primary [`Language`] assigned to this [`Buffer`].
    pub const fn language(&self) -> Option<&Arc<Language>> {
        self.language.as_ref()
    }

    /// Returns the [`Language`] at the given location.
    pub fn language_at<D: ToOffset>(&self, position: D) -> Option<Arc<Language>> {
        self.snapshot().language_at(position)
    }

    /// The buffer's language and, when the location is in an embedded one, that language after it.
    pub fn languages_at<D: ToOffset>(&self, position: D) -> Vec<Arc<Language>> {
        let embedded = self.snapshot().embedded_language_at(position.to_offset(self));
        self.language.iter().cloned().chain(embedded).collect()
    }

    /// An integer version number that accounts for all updates besides
    /// the buffer's text itself (which is versioned via a version vector).
    pub const fn non_text_state_update_count(&self) -> usize {
        self.non_text_state_update_count
    }

    /// Tells what reads the buffer's syntax that it changed, after an edit or a
    /// change of language, and indents what the edit asked to.
    fn syntax_changed(&mut self, cx: &mut Context<Self>) {
        self.non_text_state_update_count += 1;
        self.was_changed();
        self.request_autoindent(cx, Some(Duration::from_millis(300)));
        cx.emit(BufferEvent::Reparsed);
        cx.notify();
    }

    /// Assign to the buffer a set of diagnostics created by a given language server.
    pub fn update_diagnostics(
        &mut self,
        server_id: LanguageServerId,
        diagnostics: DiagnosticSet,
        cx: &mut Context<Self>,
    ) {
        if diagnostics.is_empty() {
            self.diagnostics.remove(&server_id);
        } else {
            self.diagnostics.insert(server_id, diagnostics);
        }
        self.non_text_state_update_count += 1;
        self.was_changed();
        cx.notify();
        cx.emit(BufferEvent::DiagnosticsUpdated);
    }

    pub fn buffer_diagnostics(&self, for_server: Option<LanguageServerId>) -> Vec<&DiagnosticEntry<Anchor>> {
        match for_server {
            Some(server_id) => {
                self.diagnostics.get(&server_id).map_or_else(Vec::new, |diagnostics| diagnostics.iter().collect())
            }
            None => self.diagnostics.iter().flat_map(|(_, diagnostic_set)| diagnostic_set.iter()).collect(),
        }
    }

    fn request_autoindent(&mut self, cx: &mut Context<Self>, block_budget: Option<Duration>) {
        if let Some(indent_sizes) = self.compute_autoindents() {
            let indent_sizes = cx.background_spawn(indent_sizes);
            let Some(block_budget) = block_budget else {
                self.pending_autoindent = Some(cx.spawn(async move |this, cx| {
                    let indent_sizes = indent_sizes.await;
                    this.update(cx, |this, cx| {
                        this.apply_autoindents(indent_sizes, cx);
                    })
                    .ok();
                }));
                return;
            };
            match cx.foreground_executor().block_with_timeout(block_budget, indent_sizes) {
                Ok(indent_sizes) => self.apply_autoindents(indent_sizes, cx),
                Err(indent_sizes) => {
                    self.pending_autoindent = Some(cx.spawn(async move |this, cx| {
                        let indent_sizes = indent_sizes.await;
                        this.update(cx, |this, cx| {
                            this.apply_autoindents(indent_sizes, cx);
                        })
                        .ok();
                    }));
                }
            }
        } else {
            self.autoindent_requests.clear();
            for tx in self.wait_for_autoindent_txs.drain(..) {
                tx.send(None).ok();
            }
        }
    }

    fn compute_autoindents(&self) -> Option<impl Future<Output = BTreeMap<u32, IndentSize>> + use<>> {
        let max_rows_between_yields = 100;
        let snapshot = self.snapshot();
        if snapshot.lexer_tokens.is_none() || self.autoindent_requests.is_empty() {
            return None;
        }

        let autoindent_requests = self.autoindent_requests.clone();
        Some(async move {
            let mut indent_sizes = BTreeMap::<u32, (IndentSize, bool)>::new();
            for request in autoindent_requests {
                // Resolve each edited range to its row in the current buffer and in the
                // buffer before this batch of edits.
                let mut row_ranges = Vec::new();
                let mut old_to_new_rows = BTreeMap::new();
                let mut language_indent_sizes_by_new_row = Vec::new();
                for entry in &request.entries {
                    let position = entry.range.start;
                    let new_row = position.to_point(&snapshot).row;
                    let new_end_row = entry.range.end.to_point(&snapshot).row + 1;
                    language_indent_sizes_by_new_row.push((new_row, entry.indent_size));

                    if let Some(old_row) = entry.old_row {
                        old_to_new_rows.insert(old_row, new_row);
                    }
                    row_ranges.push((new_row..new_end_row, entry.original_indent_column, entry.only_explicit_outdents));
                }

                // Build a map containing the suggested indentation for each of the edited lines
                // with respect to the state of the buffer before these edits. This map is keyed
                // by the rows for these lines in the current state of the buffer.
                let mut old_suggestions = BTreeMap::<u32, (IndentSize, bool)>::default();
                let old_edited_ranges = contiguous_ranges(old_to_new_rows.keys().copied(), max_rows_between_yields);
                let mut language_indent_sizes = language_indent_sizes_by_new_row.iter().peekable();
                let mut language_indent_size = IndentSize::default();
                for old_edited_range in old_edited_ranges {
                    let suggestions =
                        request.before_edit.suggest_autoindents(old_edited_range.clone()).into_iter().flatten();
                    for (old_row, suggestion) in old_edited_range.zip(suggestions) {
                        if let Some(suggestion) = suggestion {
                            let new_row = old_to_new_rows[&old_row];

                            // Find the indent size based on the language for this row.
                            while let Some((row, size)) = language_indent_sizes.peek() {
                                if *row > new_row {
                                    break;
                                }
                                language_indent_size = *size;
                                language_indent_sizes.next();
                            }

                            let suggested_indent = old_to_new_rows
                                .get(&suggestion.basis_row)
                                .and_then(|from_row| Some(old_suggestions.get(from_row).copied()?.0))
                                .unwrap_or_else(|| {
                                    request.before_edit.logical_indent_size_for_line(suggestion.basis_row)
                                })
                                .with_delta(suggestion.delta, language_indent_size);
                            old_suggestions.insert(new_row, (suggested_indent, suggestion.within_error));
                        }
                    }
                    yield_now().await;
                }

                // Compute new suggestions for each line, but only include them in the result
                // if they differ from the old suggestion for that line.
                let mut language_indent_sizes = language_indent_sizes_by_new_row.iter().peekable();
                let mut language_indent_size = IndentSize::default();
                for (row_range, original_indent_column, only_explicit_outdents) in row_ranges {
                    let new_edited_row_range =
                        if request.is_block_mode { row_range.start..row_range.start + 1 } else { row_range.clone() };

                    let suggestions = snapshot.suggest_autoindents(new_edited_row_range.clone()).into_iter().flatten();
                    for (new_row, suggestion) in new_edited_row_range.zip(suggestions) {
                        if let Some(suggestion) = suggestion {
                            // Find the indent size based on the language for this row.
                            while let Some((row, size)) = language_indent_sizes.peek() {
                                if *row > new_row {
                                    break;
                                }
                                language_indent_size = *size;
                                language_indent_sizes.next();
                            }

                            let suggested_indent = indent_sizes
                                .get(&suggestion.basis_row)
                                .copied()
                                .map_or_else(|| snapshot.logical_indent_size_for_line(suggestion.basis_row), |e| e.0)
                                .with_delta(suggestion.delta, language_indent_size);

                            if old_suggestions.get(&new_row).is_none_or(|(old_indentation, was_within_error)| {
                                suggested_indent != *old_indentation && (!suggestion.within_error || *was_within_error)
                            }) && (!only_explicit_outdents || suggestion.explicit_outdent)
                            {
                                indent_sizes.insert(new_row, (suggested_indent, request.ignore_empty_lines));
                            }
                        }
                    }

                    if let (true, Some(original_indent_column)) = (request.is_block_mode, original_indent_column) {
                        let new_indent = if let Some((indent, _)) = indent_sizes.get(&row_range.start) {
                            *indent
                        } else {
                            snapshot.indent_size_for_line(row_range.start)
                        };
                        let delta = new_indent.len as i64 - original_indent_column as i64;
                        if delta != 0 {
                            for row in row_range.skip(1) {
                                indent_sizes.entry(row).or_insert_with(|| {
                                    let mut size = snapshot.indent_size_for_line(row);
                                    // A line with no indentation has an arbitrary
                                    // indent kind, so it can adopt the new kind.
                                    if size.len == 0 {
                                        size.kind = new_indent.kind;
                                    }
                                    if size.kind == new_indent.kind {
                                        match delta.cmp(&0) {
                                            Ordering::Greater => size.len += delta as u32,
                                            Ordering::Less => size.len = size.len.saturating_sub(-delta as u32),
                                            Ordering::Equal => {}
                                        }
                                    }
                                    (size, request.ignore_empty_lines)
                                });
                            }
                        }
                    }

                    yield_now().await;
                }
            }

            indent_sizes
                .into_iter()
                .filter_map(
                    |(row, (indent, ignore_empty_lines))| {
                        if ignore_empty_lines && snapshot.line_len(row) == 0 { None } else { Some((row, indent)) }
                    },
                )
                .collect()
        })
    }

    fn apply_autoindents(&mut self, indent_sizes: BTreeMap<u32, IndentSize>, cx: &mut Context<Self>) {
        self.autoindent_requests.clear();
        let wait_for_autoindent_txs = mem::take(&mut self.wait_for_autoindent_txs);

        let edits: Vec<_> = indent_sizes
            .into_iter()
            .filter_map(|(row, indent_size)| {
                let current_size = indent_size_for_line(self, row);
                Self::edit_for_indent_size_adjustment(row, current_size, indent_size)
            })
            .collect();

        let preserve_preview = self.preserve_preview();
        let edit_id = self.edit(edits, None, cx);
        if preserve_preview {
            self.refresh_preview();
        }
        for tx in wait_for_autoindent_txs {
            tx.send(edit_id).ok();
        }
    }

    /// Create a minimal edit that will cause the given row to be indented
    /// with the given size. After applying this edit, the length of the line
    /// will always be at least `new_size.len`.
    pub fn edit_for_indent_size_adjustment(
        row: u32,
        current_size: IndentSize,
        new_size: IndentSize,
    ) -> Option<(Range<Point>, String)> {
        if new_size.kind == current_size.kind {
            match new_size.len.cmp(&current_size.len) {
                Ordering::Greater => {
                    let point = Point::new(row, 0);
                    Some((
                        point..point,
                        iter::repeat_n(new_size.char(), (new_size.len - current_size.len) as usize).collect::<String>(),
                    ))
                }

                Ordering::Less => {
                    Some((Point::new(row, 0)..Point::new(row, current_size.len - new_size.len), String::new()))
                }

                Ordering::Equal => None,
            }
        } else {
            Some((
                Point::new(row, 0)..Point::new(row, current_size.len),
                iter::repeat_n(new_size.char(), new_size.len as usize).collect::<String>(),
            ))
        }
    }

    /// Spawns a background task that asynchronously computes a `Diff` between the buffer's text
    /// and the given new text.
    pub fn diff<T>(&self, new_text: T, cx: &App) -> Task<Diff>
    where
        T: AsRef<str> + Send + 'static,
    {
        let old_text = self.as_rope().clone();
        let base_version = self.version();
        cx.background_spawn(async move {
            let old_text = old_text.to_string();
            let mut new_text = new_text.as_ref().to_owned();
            let line_ending = LineEnding::detect(&new_text);
            LineEnding::normalize(&mut new_text);
            let edits = text_diff(&old_text, &new_text);
            Diff { base_version, line_ending, edits }
        })
    }

    /// Spawns a background task that returns a `Diff` removing trailing whitespace from line ends.
    ///
    /// When `modified_rows` is `Some`, only lines whose row falls within one of the given ranges
    /// are trimmed; when it is `None`, the whole buffer is scanned.
    pub fn remove_trailing_whitespace(&self, modified_rows: Option<&[Range<u32>]>, cx: &App) -> Task<Diff> {
        let old_text = self.as_rope().clone();
        let line_ending = self.line_ending();
        let base_version = self.version();
        let modified_rows = modified_rows.map(<[Range<u32>]>::to_vec);
        cx.background_spawn(async move {
            let ranges = trailing_whitespace_ranges(&old_text, modified_rows.as_deref());
            let empty = Arc::<str>::from("");
            Diff {
                base_version,
                line_ending,
                edits: ranges.into_iter().map(|range| (range, Arc::clone(&empty))).collect(),
            }
        })
    }

    /// Returns a `Diff` ensuring the buffer ends with a trailing newline.
    ///
    /// When `modified_rows` is `None`, the whole buffer is considered: trailing whitespace and
    /// blank lines at the end of the file are collapsed into a single newline.
    ///
    /// When `modified_rows` is `Some`, the operation is scoped to a "Format Selection": a single
    /// newline is appended only when the last line is non-empty and its row falls within one of
    /// the ranges. Trailing blank lines are left intact so that formatting a selection cannot
    /// delete unselected rows.
    pub fn ensure_final_newline(&self, modified_rows: Option<&[Range<u32>]>) -> Diff {
        let len = self.len();
        let line_ending = self.line_ending();
        let base_version = self.version();
        let newline = Arc::<str>::from("\n");

        let edits = if len == 0 {
            Vec::new()
        } else if let Some(modified_rows) = modified_rows {
            let max_point = self.max_point();
            let last_line_is_empty = max_point.column == 0;
            let last_row_is_modified = modified_rows.iter().any(|range| range.contains(&max_point.row));
            if last_line_is_empty || !last_row_is_modified { Vec::new() } else { Vec::from([(len..len, newline)]) }
        } else {
            let mut offset = len;
            let mut already_normalized = false;
            for chunk in self.as_rope().reversed_chunks_in_range(0..len) {
                let non_whitespace_len = chunk.trim_end_matches(|c: char| c.is_ascii_whitespace()).len();
                offset -= chunk.len();
                offset += non_whitespace_len;
                if non_whitespace_len != 0 {
                    already_normalized = offset == len - 1 && chunk.get(non_whitespace_len..) == Some("\n");
                    break;
                }
            }
            if already_normalized { Vec::new() } else { Vec::from([(offset..len, newline)]) }
        };
        Diff { base_version, line_ending, edits }
    }

    /// Applies a diff to the buffer. If the buffer has changed since the given diff was
    /// calculated, then adjust the diff to account for those changes, and discard any
    /// parts of the diff that conflict with those changes.
    pub fn apply_diff(&mut self, diff: Diff, cx: &mut Context<Self>) -> Option<TransactionId> {
        let snapshot = self.snapshot();
        let mut edits_since = snapshot.edits_since::<usize>(&diff.base_version).peekable();
        let mut delta = 0;
        let adjusted_edits = diff.edits.into_iter().filter_map(|(range, new_text)| {
            while let Some(edit_since) = edits_since.peek() {
                // If the edit occurs after a diff hunk, then it does not
                // affect that hunk.
                if edit_since.old.start > range.end {
                    break;
                }
                // If the edit precedes the diff hunk, then adjust the hunk
                // to reflect the edit.
                else if edit_since.old.end < range.start {
                    delta += (edit_since.new_len() as u64).cast_signed() - (edit_since.old_len() as u64).cast_signed();
                    edits_since.next();
                }
                // If the edit intersects a diff hunk, then discard that hunk.
                else {
                    return None;
                }
            }

            let start = ((range.start as u64).cast_signed() + delta) as usize;
            let end = ((range.end as u64).cast_signed() + delta) as usize;
            Some((start..end, new_text))
        });

        self.start_transaction();
        self.text.set_line_ending(diff.line_ending);
        self.edit(adjusted_edits, None, cx);
        self.end_transaction(cx)
    }

    pub fn has_unsaved_edits(&self) -> bool {
        let (last_version, has_unsaved_edits) = self.has_unsaved_edits.take();

        if last_version == self.version {
            self.has_unsaved_edits.set((last_version, has_unsaved_edits));
            return has_unsaved_edits;
        }

        let has_edits = self.has_edits_since(&self.saved_version);
        self.has_unsaved_edits.set((self.version.clone(), has_edits));
        has_edits
    }

    /// Checks if the buffer has unsaved changes.
    pub fn is_dirty(&self) -> bool {
        if self.capability == Capability::ReadOnly {
            return false;
        }
        if self.has_conflict {
            return true;
        }
        match self.file.as_ref().map(|f| f.disk_state()) {
            Some(DiskState::New | DiskState::Deleted) => !self.is_empty() && self.has_unsaved_edits(),
            _ => self.has_unsaved_edits(),
        }
    }

    /// Checks if the buffer and its file have both changed since the buffer
    /// was last saved or reloaded.
    pub fn has_conflict(&self) -> bool {
        if self.has_conflict {
            return true;
        }
        let Some(file) = self.file.as_ref() else {
            return false;
        };
        match file.disk_state() {
            DiskState::New => false,
            DiskState::Present { mtime, .. } => match self.saved_mtime {
                Some(saved_mtime) => mtime.bad_is_greater_than(saved_mtime) && self.has_unsaved_edits(),
                None => true,
            },
            DiskState::Deleted => false,
            DiskState::Historic { .. } => false,
        }
    }

    /// Gets a [`Subscription`] that tracks all of the changes to the buffer's text.
    pub fn subscribe(&mut self) -> Subscription<usize> {
        self.text.subscribe()
    }

    /// Registers a set that receives this buffer's id whenever the buffer changes.
    ///
    /// This allows downstream code to check if the buffer has changed without
    /// waiting for an effect cycle, which would be required if using events.
    pub fn record_changes(&mut self, changed_buffers: rc::Weak<RefCell<FxHashSet<BufferId>>>) {
        if let Err(ix) =
            self.changed_buffer_sets.binary_search_by_key(&rc::Weak::as_ptr(&changed_buffers), rc::Weak::as_ptr)
        {
            self.changed_buffer_sets.insert(ix, changed_buffers);
        }
    }

    /// Inserts this buffer's id into every set registered with [`Buffer::record_changes`].
    fn was_changed(&mut self) {
        let buffer_id = self.buffer_id();
        self.changed_buffer_sets.retain(|changed_buffers| {
            changed_buffers
                .upgrade()
                .inspect(|changed_buffers| {
                    changed_buffers.borrow_mut().insert(buffer_id);
                })
                .is_some()
        });
    }

    /// Starts a transaction, if one is not already in-progress. When undoing or
    /// redoing edits, all of the edits performed within a transaction are undone
    /// or redone together.
    pub fn start_transaction(&mut self) -> Option<TransactionId> {
        self.start_transaction_at(Instant::now())
    }

    /// Starts a transaction, providing the current time. Subsequent transactions
    /// that occur within a short period of time will be grouped together. This
    /// is controlled by the buffer's undo grouping duration.
    pub fn start_transaction_at(&mut self, now: Instant) -> Option<TransactionId> {
        self.transaction_depth += 1;
        if self.was_dirty_before_starting_transaction.is_none() {
            self.was_dirty_before_starting_transaction = Some(self.is_dirty());
        }
        self.text.start_transaction_at(now)
    }

    /// Terminates the current transaction, if this is the outermost transaction.
    pub fn end_transaction(&mut self, cx: &mut Context<Self>) -> Option<TransactionId> {
        self.end_transaction_at(Instant::now(), cx)
    }

    /// Terminates the current transaction, providing the current time. Subsequent transactions
    /// that occur within a short period of time will be grouped together. This
    /// is controlled by the buffer's undo grouping duration.
    pub fn end_transaction_at(&mut self, now: Instant, cx: &mut Context<Self>) -> Option<TransactionId> {
        self.end_transaction_at_internal(now, cx)
    }

    fn end_transaction_at_internal(&mut self, now: Instant, cx: &mut Context<Self>) -> Option<TransactionId> {
        assert!(self.transaction_depth > 0);
        self.transaction_depth -= 1;
        let was_dirty = if self.transaction_depth == 0 {
            self.was_dirty_before_starting_transaction.take().expect("transaction was started")
        } else {
            false
        };
        if let Some((transaction_id, start_version)) = self.text.end_transaction_at(now) {
            self.did_edit(&start_version, was_dirty, cx);
            Some(transaction_id)
        } else {
            None
        }
    }

    /// Manually add a transaction to the buffer's undo history.
    pub fn push_transaction(&mut self, transaction: Transaction, now: Instant) {
        self.text.push_transaction(transaction, now);
    }

    /// Differs from `push_transaction` in that it does not clear the redo
    /// stack. Intended to be used to create a parent transaction to merge
    /// potential child transactions into.
    ///
    /// The caller is responsible for removing it from the undo history using
    /// `forget_transaction` if no edits are merged into it. Otherwise, if edits
    /// are merged into this transaction, the caller is responsible for ensuring
    /// the redo stack is cleared. The easiest way to ensure the redo stack is
    /// cleared is to create transactions with the usual `start_transaction` and
    /// `end_transaction` methods and merging the resulting transactions into
    /// the transaction created by this method.
    pub fn push_empty_transaction(&mut self, now: Instant) -> TransactionId {
        self.text.push_empty_transaction(now)
    }

    /// Prevent the last transaction from being grouped with any subsequent transactions,
    /// even if they occur with the buffer's undo grouping duration.
    pub fn finalize_last_transaction(&mut self) -> Option<&Transaction> {
        self.text.finalize_last_transaction()
    }

    /// Manually group all changes since a given transaction.
    pub fn group_until_transaction(&mut self, transaction_id: TransactionId) {
        self.text.group_until_transaction(transaction_id);
    }

    /// Manually remove a transaction from the buffer's undo history.
    pub fn forget_transaction(&mut self, transaction_id: TransactionId) -> Option<Transaction> {
        self.text.forget_transaction(transaction_id)
    }

    /// Retrieve a transaction from the buffer's undo history.
    pub fn get_transaction(&self, transaction_id: TransactionId) -> Option<&Transaction> {
        self.text.get_transaction(transaction_id)
    }

    /// Manually merge two transactions in the buffer's undo history.
    pub fn merge_transactions(&mut self, transaction: TransactionId, destination: TransactionId) {
        self.text.merge_transactions(transaction, destination);
    }

    /// Resolves with the id of the edit that applied the pending autoindent, if it changed anything.
    pub fn wait_for_autoindent_applied(&mut self) -> Option<oneshot::Receiver<Option<clock::Lamport>>> {
        if self.autoindent_requests.is_empty() {
            return None;
        }
        let (tx, rx) = oneshot::channel();
        self.wait_for_autoindent_txs.push(tx);
        Some(rx)
    }

    /// Replaces the buffer's entire text.
    pub fn set_text<T>(&mut self, text: T, cx: &mut Context<Self>) -> Option<clock::Lamport>
    where
        T: Into<Arc<str>>,
    {
        self.autoindent_requests.clear();
        self.edit([(0..self.len(), text)], None, cx)
    }

    /// Appends the given text to the end of the buffer.
    pub fn append<T>(&mut self, text: T, cx: &mut Context<Self>) -> Option<clock::Lamport>
    where
        T: Into<Arc<str>>,
    {
        self.edit([(self.len()..self.len(), text)], None, cx)
    }

    /// Applies the given edits to the buffer. Each edit is specified as a range of text to
    /// delete, and a string of text to insert at that location. Adjacent edits are coalesced.
    /// Inserted text is normalized to LF line endings before being applied.
    ///
    /// If an [`AutoindentMode`] is provided, then the buffer will enqueue an auto-indent
    /// request for the edited ranges, which will be processed when the buffer finishes
    /// parsing.
    ///
    /// Parsing takes place at the end of a transaction, and may compute synchronously
    /// or asynchronously, depending on the changes.
    pub fn edit<I, S, T>(
        &mut self,
        edits_iter: I,
        autoindent_mode: Option<AutoindentMode>,
        cx: &mut Context<Self>,
    ) -> Option<clock::Lamport>
    where
        I: IntoIterator<Item = (Range<S>, T)>,
        S: ToOffset,
        T: Into<Arc<str>>,
    {
        self.edit_internal(edits_iter, autoindent_mode, true, AutoIndentExclusion::PrecedingLine, cx)
    }

    /// Like [`edit`](Self::edit), but preserves the following line's
    /// indentation when the inserted text ends with a newline.
    pub fn edit_before<I, S, T>(
        &mut self,
        edits_iter: I,
        autoindent_mode: Option<AutoindentMode>,
        cx: &mut Context<Self>,
    ) -> Option<clock::Lamport>
    where
        I: IntoIterator<Item = (Range<S>, T)>,
        S: ToOffset,
        T: Into<Arc<str>>,
    {
        self.edit_internal(edits_iter, autoindent_mode, true, AutoIndentExclusion::FollowingLine, cx)
    }

    /// Like [`edit`](Self::edit), but does not coalesce adjacent edits.
    pub fn edit_non_coalesce<I, S, T>(
        &mut self,
        edits_iter: I,
        autoindent_mode: Option<AutoindentMode>,
        cx: &mut Context<Self>,
    ) -> Option<clock::Lamport>
    where
        I: IntoIterator<Item = (Range<S>, T)>,
        S: ToOffset,
        T: Into<Arc<str>>,
    {
        self.edit_internal(edits_iter, autoindent_mode, false, AutoIndentExclusion::PrecedingLine, cx)
    }

    fn edit_internal<I, S, T>(
        &mut self,
        edits_iter: I,
        autoindent_mode: Option<AutoindentMode>,
        coalesce_adjacent: bool,
        autoindent_exclusion: AutoIndentExclusion,
        cx: &mut Context<Self>,
    ) -> Option<clock::Lamport>
    where
        I: IntoIterator<Item = (Range<S>, T)>,
        S: ToOffset,
        T: Into<Arc<str>>,
    {
        // Skip invalid edits and coalesce contiguous ones.
        let mut edits: Vec<(Range<usize>, Arc<str>)> = Vec::new();

        for (range, new_text) in edits_iter {
            let mut range = range.start.to_offset(self)..range.end.to_offset(self);

            if range.start > range.end {
                mem::swap(&mut range.start, &mut range.end);
            }
            let new_text = new_text.into();
            if !new_text.is_empty() || !range.is_empty() {
                let prev_edit = edits.last_mut();
                let should_coalesce = prev_edit.as_ref().is_some_and(|(prev_range, _)| {
                    if coalesce_adjacent { prev_range.end >= range.start } else { prev_range.end > range.start }
                });

                if let Some((prev_range, prev_text)) = prev_edit
                    && should_coalesce
                {
                    prev_range.end = cmp::max(prev_range.end, range.end);
                    *prev_text = format!("{prev_text}{new_text}").into();
                } else {
                    edits.push((range, new_text));
                }
            }
        }
        if edits.is_empty() {
            return None;
        }

        self.start_transaction();
        self.pending_autoindent.take();
        let autoindent_request =
            autoindent_mode.filter(|_| self.language.is_some()).map(|mode| (self.snapshot(), mode));

        let edit_id = self.text.edit(edits.iter().cloned());

        if let Some((before_edit, mode)) = autoindent_request {
            let mut delta = 0_isize;
            let entries: Vec<_> = edits
                .into_iter()
                .enumerate()
                .map(|(ix, (range, new_text))| {
                    let new_text = LineEnding::normalize_arc(new_text);
                    let new_text_length = new_text.len();
                    let old_start = range.start.to_point(&before_edit);
                    let old_end = range.end.to_point(&before_edit);
                    let new_start = (delta + range.start.cast_signed()) as usize;
                    let range_len = range.end - range.start;
                    delta += new_text_length.cast_signed() - range_len.cast_signed();

                    // Decide what range of the insertion to auto-indent, and whether
                    // the first line of the insertion should be considered a newly-inserted line
                    // or an edit to an existing line.
                    let mut range_of_insertion_to_indent = 0..new_text_length;
                    let mut first_line_is_new = true;

                    let old_line_start = before_edit.indent_size_for_line(old_start.row).len;
                    let old_line_end = before_edit.line_len(old_start.row);

                    if old_start.column > old_line_start {
                        first_line_is_new = false;
                    }

                    if !new_text.contains('\n') && (old_end.row == old_start.row || old_line_end == old_line_start) {
                        first_line_is_new = false;
                    }

                    // When the insertion introduces a line boundary, exclude
                    // the adjacent pre-existing line from auto-indentation.
                    match autoindent_exclusion {
                        AutoIndentExclusion::PrecedingLine => {
                            if new_text.starts_with('\n') {
                                range_of_insertion_to_indent.start += 1;
                                first_line_is_new = true;
                            }
                        }
                        AutoIndentExclusion::FollowingLine => {
                            if new_text.ends_with('\n') {
                                range_of_insertion_to_indent.end -= 1;
                                first_line_is_new = true;
                            }
                        }
                    }

                    let mut original_indent_column = None;
                    if let AutoindentMode::Block { original_indent_columns } = &mode {
                        original_indent_column = Some(if new_text.starts_with('\n') {
                            indent_size_for_text(new_text[range_of_insertion_to_indent.clone()].chars()).len
                        } else {
                            original_indent_columns.get(ix).copied().flatten().unwrap_or_else(|| {
                                indent_size_for_text(new_text[range_of_insertion_to_indent.clone()].chars()).len
                            })
                        });

                        // Avoid auto-indenting the line after the edit.
                        if new_text[range_of_insertion_to_indent.clone()].ends_with('\n') {
                            range_of_insertion_to_indent.end -= 1;
                        }
                    }

                    AutoindentRequestEntry {
                        only_explicit_outdents: matches!(mode, AutoindentMode::PreserveSingleLine)
                            && old_start.row == old_end.row
                            && !new_text.contains('\n'),
                        original_indent_column,
                        old_row: if first_line_is_new { None } else { Some(old_start.row) },
                        indent_size: before_edit.language_indent_size_at(range.start, cx),
                        range: self.anchor_before(new_start + range_of_insertion_to_indent.start)
                            ..self.anchor_after(new_start + range_of_insertion_to_indent.end),
                    }
                })
                .collect();

            if !entries.is_empty() {
                self.autoindent_requests.push(Arc::new(AutoindentRequest {
                    before_edit,
                    entries,
                    is_block_mode: matches!(mode, AutoindentMode::Block { .. }),
                    ignore_empty_lines: false,
                }));
            }
        }

        self.end_transaction(cx);
        self.was_changed();
        Some(edit_id)
    }

    fn did_edit(&mut self, old_version: &clock::Global, was_dirty: bool, cx: &mut Context<Self>) {
        self.was_changed();

        if self.edits_since::<usize>(old_version).next().is_none() {
            return;
        }

        self.pending_autoindent.take();
        self.syntax_changed(cx);
        cx.emit(BufferEvent::Edited);
        let is_dirty = self.is_dirty();
        if was_dirty != is_dirty {
            cx.emit(BufferEvent::DirtyChanged);
        }
        if was_dirty
            && !is_dirty
            && let Some(file) = self.file.as_ref()
            && matches!(file.disk_state(), DiskState::Present { .. })
            && file.disk_state().mtime() != self.saved_mtime
        {
            cx.emit(BufferEvent::ReloadNeeded);
        }
        cx.notify();
    }

    pub fn autoindent_ranges<I, T>(&mut self, ranges: I, cx: &mut Context<Self>)
    where
        I: IntoIterator<Item = Range<T>>,
        T: ToOffset + Copy,
    {
        let before_edit = self.snapshot();
        let entries = ranges
            .into_iter()
            .map(|range| AutoindentRequestEntry {
                range: before_edit.anchor_before(range.start)..before_edit.anchor_after(range.end),
                old_row: None,
                indent_size: before_edit.language_indent_size_at(range.start, cx),
                original_indent_column: None,
                only_explicit_outdents: false,
            })
            .collect();
        self.autoindent_requests.push(Arc::new(AutoindentRequest {
            before_edit,
            entries,
            is_block_mode: false,
            ignore_empty_lines: true,
        }));
        self.request_autoindent(cx, Some(Duration::from_micros(300)));
    }

    /// Undoes the most recent transaction.
    pub fn undo(&mut self, cx: &mut Context<Self>) -> Option<TransactionId> {
        let was_dirty = self.is_dirty();
        let old_version = self.version.clone();

        if let Some(transaction_id) = self.text.undo() {
            self.did_edit(&old_version, was_dirty, cx);
            Some(transaction_id)
        } else {
            None
        }
    }

    /// Manually undoes a specific transaction in the buffer's undo history.
    pub fn undo_transaction(&mut self, transaction_id: TransactionId, cx: &mut Context<Self>) -> bool {
        let was_dirty = self.is_dirty();
        let old_version = self.version.clone();
        let undone = self.text.undo_transaction(transaction_id);
        if undone {
            self.did_edit(&old_version, was_dirty, cx);
        }
        undone
    }

    /// Manually undoes all changes after a given transaction in the buffer's undo history.
    pub fn undo_to_transaction(&mut self, transaction_id: TransactionId, cx: &mut Context<Self>) -> bool {
        let was_dirty = self.is_dirty();
        let old_version = self.version.clone();

        let undone = self.text.undo_to_transaction(transaction_id);
        if undone {
            self.did_edit(&old_version, was_dirty, cx);
        }
        undone
    }

    /// Manually redoes a specific transaction in the buffer's redo history.
    pub fn redo(&mut self, cx: &mut Context<Self>) -> Option<TransactionId> {
        let was_dirty = self.is_dirty();
        let old_version = self.version.clone();

        if let Some(transaction_id) = self.text.redo() {
            self.did_edit(&old_version, was_dirty, cx);
            Some(transaction_id)
        } else {
            None
        }
    }

    /// Manually undoes all changes until a given transaction in the buffer's redo history.
    pub fn redo_to_transaction(&mut self, transaction_id: TransactionId, cx: &mut Context<Self>) -> bool {
        let was_dirty = self.is_dirty();
        let old_version = self.version.clone();

        let redone = self.text.redo_to_transaction(transaction_id);
        if redone {
            self.did_edit(&old_version, was_dirty, cx);
        }
        redone
    }

    /// Override current completion triggers with the user-provided completion triggers.
    pub fn set_completion_triggers(
        &mut self,
        server_id: LanguageServerId,
        triggers: BTreeSet<String>,
        cx: &mut Context<Self>,
    ) {
        if triggers.is_empty() {
            self.completion_triggers_per_language_server.remove(&server_id);
        } else {
            self.completion_triggers_per_language_server.insert(server_id, triggers);
        }
        self.completion_triggers = self
            .completion_triggers_per_language_server
            .values()
            .flat_map(|triggers| triggers.iter().cloned())
            .collect();
        self.was_changed();
        cx.notify();
    }

    /// Returns a list of strings which trigger a completion menu for this language.
    /// Usually this is driven by LSP server which returns a list of trigger characters for completions.
    pub const fn completion_triggers(&self) -> &BTreeSet<String> {
        &self.completion_triggers
    }

    /// Call this directly after performing edits to prevent the preview tab
    /// from being dismissed by those edits. It causes `should_dismiss_preview`
    /// to return false until there are additional edits.
    fn refresh_preview(&mut self) {
        self.preview_version = self.version.clone();
    }

    /// Whether we should preserve the preview status of a tab containing this buffer.
    pub fn preserve_preview(&self) -> bool {
        !self.has_edits_since(&self.preview_version)
    }

    pub const fn set_group_interval(&mut self, group_interval: Duration) {
        self.text.set_group_interval(group_interval);
    }

    // TODO: see if ep can use this instead of Buffer::branch
    pub fn snapshot_with_edits<I, S, T>(&mut self, edits: I, cx: &mut Context<Self>) -> Task<EditedBufferSnapshot>
    where
        I: IntoIterator<Item = (Range<S>, T)>,
        S: ToOffset,
        T: Into<Arc<str>>,
    {
        let mut snapshot = self.snapshot();
        let new_text = self.text.snapshot_with_edits(edits);
        cx.background_spawn(async move {
            snapshot.text = new_text.snapshot.clone();
            EditedBufferSnapshot { text: new_text, snapshot }
        })
    }

    pub fn fast_forward(&mut self, edited: EditedBufferSnapshot, cx: &mut Context<Self>) {
        let base_version = edited.text.base_version.clone();
        let did_edit = edited.text.did_edit;
        self.text.fast_forward(edited.text);
        if did_edit {
            self.did_edit(&base_version, false, cx);
        }
    }
}

pub struct EditedBufferSnapshot {
    text: text::EditedBufferSnapshot,
    snapshot: BufferSnapshot,
}

impl EditedBufferSnapshot {
    pub const fn snapshot(&self) -> &BufferSnapshot {
        &self.snapshot
    }

    pub const fn base_version(&self) -> &clock::Global {
        &self.text.base_version
    }
}

impl EventEmitter<BufferEvent> for Buffer {}

impl Deref for Buffer {
    type Target = TextBuffer;

    fn deref(&self) -> &Self::Target {
        &self.text
    }
}

impl BufferSnapshot {
    /// Returns [`IndentSize`] for a given line that respects user settings and
    /// language preferences.
    pub fn indent_size_for_line(&self, row: u32) -> IndentSize {
        indent_size_for_line(self, row)
    }

    /// The indentation that the block comment closed on `position`'s row belongs
    /// at, or `None` if that row is not the closing line of a multi-line block
    /// comment.
    ///
    /// A closing delimiter is conventionally indented one column past its opening
    /// delimiter, so that it lines up with the comment's prefixes:
    ///
    /// ```text
    /// /**
    ///  * doc
    ///  */
    /// ```
    ///
    /// That extra column belongs to the comment rather than to the surrounding
    /// code, which makes the closing row's own indentation a poor basis for
    /// indenting whatever follows it. The opening row's indentation is used
    /// instead.
    ///
    /// Requires the row to hold nothing but whitespace and the closing delimiter,
    /// and `position` to be at or past the end of that delimiter, so that
    /// splitting the delimiter itself is left alone. Also requires the comment or
    /// string to end with the delimiter, so that a line which merely looks
    /// like a closing delimiter is not mistaken for one.
    pub fn block_comment_closing_indent(&self, position: Point) -> Option<IndentSize> {
        let row = position.row;
        let indent_len = self.indent_size_for_line(row).len;
        let delimiter_start = Point::new(row, indent_len);
        let language = self.language_scope_at(delimiter_start)?;
        // A few languages describe a string literal in `block_comment` rather
        // than a comment (Python's `"""`), so either scope is accepted. Relying
        // on the override scope keeps this out of the business of guessing at
        // grammar node names.
        if !matches!(language.override_name(), Some("comment" | "string")) {
            return None;
        }

        let delimiter_len =
            [language.documentation_comment(), language.block_comment()].into_iter().flatten().find_map(|config| {
                let delimiter = config.end.trim_start();
                if delimiter.is_empty() {
                    return None;
                }
                let mut chars = self.chars_at(delimiter_start);
                if !delimiter.chars().all(|expected| chars.next() == Some(expected)) {
                    return None;
                }
                if !chars.take_while(|c| *c != '\n').all(char::is_whitespace) {
                    return None;
                }
                Some(delimiter.len() as u32)
            })?;
        if position.column < indent_len + delimiter_len {
            return None;
        }

        let delimiter_end = Point::new(row, indent_len + delimiter_len).to_offset(self);
        let comment = self.lexer_tokens()?.region_ending_at(delimiter_end)?;
        let opening_row = comment.start.to_point(self).row;
        (opening_row < row).then(|| self.indent_size_for_line(opening_row))
    }

    /// Like [`Self::indent_size_for_line`], but reports the indentation a row
    /// logically sits at, which differs from its physical indentation on the
    /// closing line of a block comment. See [`Self::block_comment_closing_indent`].
    fn logical_indent_size_for_line(&self, row: u32) -> IndentSize {
        self.block_comment_closing_indent(Point::new(row, self.line_len(row)))
            .unwrap_or_else(|| self.indent_size_for_line(row))
    }

    /// Returns [`IndentSize`] for a given position that respects user settings
    /// and language preferences.
    pub fn language_indent_size_at<T: ToOffset>(&self, position: T, cx: &App) -> IndentSize {
        let settings = self.settings_at(position, cx);
        if settings.hard_tabs { IndentSize::tab() } else { IndentSize::spaces(settings.tab_size.get()) }
    }

    /// Retrieve the suggested indent size for all of the given rows. The unit of indentation
    /// is passed in as `single_indent_size`.
    pub fn suggested_indents(
        &self,
        rows: impl Iterator<Item = u32>,
        single_indent_size: IndentSize,
    ) -> BTreeMap<u32, IndentSize> {
        let mut result = BTreeMap::new();

        for row_range in contiguous_ranges(rows, 10) {
            let Some(suggestions) = self.suggest_autoindents(row_range.clone()) else {
                break;
            };

            for (row, suggestion) in row_range.zip(suggestions) {
                let indent_size = if let Some(suggestion) = suggestion {
                    result
                        .get(&suggestion.basis_row)
                        .copied()
                        .unwrap_or_else(|| self.logical_indent_size_for_line(suggestion.basis_row))
                        .with_delta(suggestion.delta, single_indent_size)
                } else {
                    self.indent_size_for_line(row)
                };

                result.insert(row, indent_size);
            }
        }

        result
    }

    fn suggest_autoindents(&self, row_range: Range<u32>) -> Option<Vec<Option<IndentSuggestion>>> {
        let config = &self.language.as_ref()?.config;
        let tokens = self.lexer_tokens.as_ref()?.tokens(&self.text)?;
        Some(bracket_indent_suggestions(&self.text, &tokens, config, row_range))
    }

    /// Iterates over chunks of text in the given range of the buffer. Text is chunked
    /// in an arbitrary way due to being stored in a [`Rope`](text::Rope). The text is also
    /// returned in chunks where each chunk has a single syntax highlighting style and
    /// diagnostic status.
    pub fn chunks<T: ToOffset>(&self, range: Range<T>, language_aware: LanguageAwareStyling) -> BufferChunks<'_> {
        let range = range.start.to_offset(self)..range.end.to_offset(self);

        let runs = language_aware.syntax.then(|| self.highlight_runs(range.clone())).flatten();
        BufferChunks::new(self.text.as_rope(), range, runs, language_aware.diagnostics, Some(self))
    }

    fn highlight_runs(&self, range: Range<usize>) -> Option<Vec<HighlightRun>> {
        Some(self.lexer_tokens.as_ref()?.tokens(&self.text)?.highlight_runs(range))
    }

    /// Returns the main [`Language`].
    pub const fn language(&self) -> Option<&Arc<Language>> {
        self.language.as_ref()
    }

    /// The language at the given location: that of the embedded part it is in
    /// (a Markdown code fence, an HTML script), or else the buffer's.
    pub fn language_at<D: ToOffset>(&self, position: D) -> Option<Arc<Language>> {
        self.embedded_language_at(position.to_offset(self)).or_else(|| self.language.clone())
    }

    fn embedded_language_at(&self, offset: usize) -> Option<Arc<Language>> {
        let grammar = self.lexer_tokens()?.embedded_at(offset)?;
        self.language_registry.as_ref()?.language_for_grammar(grammar)
    }

    /// The buffer's language and those embedded in it.
    pub fn languages(&self) -> Vec<Arc<Language>> {
        let mut languages = self.language.iter().cloned().collect::<Vec<_>>();
        if let Some(tokens) = self.lexer_tokens()
            && let Some(registry) = &self.language_registry
        {
            let mut grammars = tokens.embedded_names().collect::<Vec<_>>();
            grammars.sort_unstable();
            grammars.dedup();
            languages.extend(grammars.into_iter().filter_map(|grammar| registry.language_for_grammar(grammar)));
        }
        languages
    }

    /// Returns the settings for the language at the given location.
    pub fn settings_at<D: ToOffset>(&self, position: D, cx: &App) -> Arc<LanguageSettings> {
        match self.embedded_language_at(position.to_offset(self)) {
            Some(language) if Some(&language) != self.language() => {
                all_language_settings(cx).language(Some(&language.name()))
            }
            _ => Arc::clone(&self.settings),
        }
    }

    /// Returns the settings for the buffer's language.
    pub const fn settings(&self) -> &Arc<LanguageSettings> {
        &self.settings
    }

    pub fn char_classifier_at<T: ToOffset>(&self, point: T) -> CharClassifier {
        CharClassifier::new(self.language_scope_at(point))
    }

    /// What the lexer knows about this text, when the grammar is the buffer's language's.
    fn lexer_tokens(&self) -> Option<Arc<Tokens>> {
        self.lexer_tokens.as_ref().filter(|tokens| tokens.structural())?.tokens(&self.text)
    }

    /// Returns the [`LanguageScope`] at the given location.
    pub fn language_scope_at<D: ToOffset>(&self, position: D) -> Option<LanguageScope> {
        let offset = position.to_offset(self);
        let language = self.language.as_ref()?;
        let Some(tokens) = self.lexer_tokens() else {
            return Some(language.default_scope());
        };
        let embedded = tokens
            .embedded_at(offset)
            .and_then(|grammar| self.language_registry.as_ref()?.language_for_grammar(grammar));
        Some(embedded.as_ref().unwrap_or(language).class_scope(tokens.classes_at(offset)))
    }

    /// Returns a tuple of the range and character kind of the word
    /// surrounding the given position.
    pub fn surrounding_word<T: ToOffset>(
        &self,
        start: T,
        scope_context: Option<CharScopeContext>,
    ) -> (Range<usize>, Option<CharKind>) {
        let mut start = start.to_offset(self);
        let mut end = start;
        let mut next_chars = self.chars_at(start).take(128).peekable();
        let mut prev_chars = self.reversed_chars_at(start).take(128).peekable();

        let classifier = self.char_classifier_at(start).scope_context(scope_context);
        let word_kind = cmp::max(
            prev_chars.peek().copied().map(|c| classifier.kind(c)),
            next_chars.peek().copied().map(|c| classifier.kind(c)),
        );

        for ch in prev_chars {
            if Some(classifier.kind(ch)) == word_kind && ch != '\n' {
                start -= ch.len_utf8();
            } else {
                break;
            }
        }

        for ch in next_chars {
            if Some(classifier.kind(ch)) == word_kind && ch != '\n' {
                end += ch.len_utf8();
            } else {
                break;
            }
        }

        (start..end, word_kind)
    }

    /// The smallest of what holds `range` and is larger than it: a
    /// highlighted token, a string or comment, a bracket pair without and
    /// then with its brackets, and at last the whole buffer.
    pub fn enclosing_range<T: ToOffset>(&self, range: Range<T>) -> Option<Range<usize>> {
        let range = range.start.to_offset(self)..range.end.to_offset(self);
        let enclosing = self.lexer_tokens().and_then(|tokens| tokens.enclosing_range(range.clone()));
        enclosing.or_else(|| (range.len() < self.len()).then(|| 0..self.len()))
    }

    /// The Rust items that only tests build: those under a test attribute.
    pub fn test_item_ranges(&self) -> Vec<Range<usize>> {
        let Some(tokens) = self.lexer_tokens() else {
            return Vec::new();
        };
        tokens.attributed_items(&self.text(), test_code::is_test_attribute)
    }

    /// The closing tag to insert after the `>` that ends at `offset`, if that
    /// `>` ends an opening tag which nothing closes.
    pub fn closing_tag_at(&self, offset: usize) -> Option<String> {
        let tokens = self.lexer_tokens()?;
        let source = self.text();
        let name = tokens.opened_tag(&source, offset.checked_sub(1)?)?;
        (name.is_empty() || tokens.unclosed_tags(&source, name) > 0).then(|| format!("</{name}>"))
    }

    /// The outline a buffer has without a language server: the headings of a Markdown buffer.
    ///
    /// This method allows passing an optional [`SyntaxTheme`] to
    /// syntax-highlight the returned symbols.
    pub fn outline(&self, theme: Option<&SyntaxTheme>) -> Outline<Anchor> {
        Outline::new(self.heading_items(theme))
    }

    /// The outline items that contain the given position, outermost first.
    pub fn symbols_containing<T: ToOffset>(
        &self,
        position: T,
        theme: Option<&SyntaxTheme>,
    ) -> Vec<OutlineItem<Anchor>> {
        let position = position.to_offset(self);
        let mut items = self.heading_items(theme);
        items.retain(|item| item.range.start.to_offset(self) <= position && position <= item.range.end.to_offset(self));
        items
    }

    /// One item per heading, spanning to the next heading that is not deeper.
    fn heading_items(&self, theme: Option<&SyntaxTheme>) -> Vec<OutlineItem<Anchor>> {
        let Some(tokens) = self
            .lexer_tokens()
            .filter(|_| self.lexer_tokens.as_ref().is_some_and(|lexer| lexer.grammar().name() == "markdown"))
        else {
            return Vec::new();
        };
        let headings = tokens
            .headings()
            .map(|range| {
                let line = self.text_for_range(range.clone()).collect::<String>();
                (range, line.bytes().take_while(|byte| *byte == b'#').count(), line)
            })
            .collect::<Vec<_>>();
        let tree = heading_tree(&headings.iter().map(|(range, level, _)| (range.start, *level)).collect::<Vec<_>>());
        let mut items = Vec::with_capacity(headings.len());
        for ((range, level, line), (depth, end)) in headings.iter().zip(tree) {
            let end = end.unwrap_or(self.len());
            let name_start = line.len() - line[*level..].trim_start().len();
            let style = theme.and_then(|theme| {
                let id = tokens.highlight_runs(range.clone()).first()?.1;
                Some((0..line.len(), *theme.get(id)?))
            });
            items.push(OutlineItem {
                depth,
                range: self.anchor_after(range.start)..self.anchor_before(end.max(range.end)),
                selection_range: self.anchor_after(range.start + name_start)..self.anchor_before(range.end),
                source_range_for_text: self.anchor_after(range.start)..self.anchor_before(range.end),
                text: line.clone().into(),
                highlight_ranges: style.into_iter().collect(),
                name_ranges: iter::once(name_start..line.len()).collect(),
                body_range: None,
                annotation_range: None,
            });
        }
        items
    }

    /// What to spell check among the ranges of the lexer's prose (comments,
    /// strings, markup text, defined names) that overlap `range`. `None` when
    /// the buffer has no lexer grammar.
    pub fn spell_check_ranges<T: ToOffset>(&self, range: Range<T>) -> Option<Vec<Range<usize>>> {
        let range = range.start.to_offset(self)..range.end.to_offset(self);
        Some(self.lexer_tokens()?.prose_ranges(range).collect())
    }

    /// Returns if the buffer contains any diagnostics.
    pub fn has_diagnostics(&self) -> bool {
        !self.diagnostics.is_empty()
    }

    /// Returns all the diagnostics intersecting the given range.
    pub fn diagnostics_in_range<'a, T, O>(
        &'a self,
        search_range: Range<T>,
        reversed: bool,
    ) -> impl 'a + Iterator<Item = DiagnosticEntryRef<'a, O>>
    where
        T: 'a + Clone + ToOffset,
        O: 'a + FromAnchor,
    {
        self.diagnostic_entries_in_range(search_range, reversed).map(|entry| entry.resolve(self))
    }

    /// Returns the stored entries that intersect the given range, with their ranges
    /// and related information left in the buffer's own coordinates.
    pub fn diagnostic_entries_in_range<'a, T>(
        &'a self,
        search_range: Range<T>,
        reversed: bool,
    ) -> impl 'a + Iterator<Item = &'a DiagnosticEntry<Anchor>>
    where
        T: 'a + Clone + ToOffset,
    {
        self.diagnostic_entries_in_range_with_server_id(search_range, reversed).map(|(_, entry)| entry)
    }

    /// Returns the stored entries that intersect the given range along with the
    /// language server that produced each diagnostic.
    pub fn diagnostic_entries_in_range_with_server_id<'a, T>(
        &'a self,
        search_range: Range<T>,
        reversed: bool,
    ) -> impl 'a + Iterator<Item = (LanguageServerId, &'a DiagnosticEntry<Anchor>)>
    where
        T: 'a + Clone + ToOffset,
    {
        let mut iterators: Vec<_> = self
            .diagnostics
            .iter()
            .map(|(server_id, collection)| {
                (*server_id, collection.entries_in_range::<T>(search_range.clone(), self, true, reversed).peekable())
            })
            .collect();

        iter::from_fn(move || {
            let (next_ix, _) =
                iterators.iter_mut().enumerate().filter_map(|(ix, (_, iter))| Some((ix, iter.peek()?))).min_by(
                    |(_, a), (_, b)| {
                        let cmp = a
                            .range
                            .start
                            .cmp(&b.range.start, self)
                            // when range is equal, sort by diagnostic severity
                            .then(a.diagnostic.severity.cmp(&b.diagnostic.severity))
                            // and stabilize order with group_id
                            .then(a.diagnostic.group_id.cmp(&b.diagnostic.group_id));
                        if reversed { cmp.reverse() } else { cmp }
                    },
                )?;
            let (server_id, iterator) = iterators.get_mut(next_ix)?;
            let server_id = *server_id;
            iterator.next().map(|entry| (server_id, entry))
        })
    }

    /// Returns an iterator over the diagnostics for the given group.
    pub fn diagnostic_group<O>(&self, group_id: usize) -> impl Iterator<Item = DiagnosticEntryRef<'_, O>> + use<'_, O>
    where
        O: FromAnchor + 'static,
    {
        self.diagnostics.iter().flat_map(move |(_, set)| set.group(group_id, self))
    }

    /// An integer version number that accounts for all updates besides
    /// the buffer's text itself (which is versioned via a version vector).
    pub const fn non_text_state_update_count(&self) -> usize {
        self.non_text_state_update_count
    }

    /// Returns a snapshot of underlying file.
    pub fn file(&self) -> Option<&Arc<dyn File>> {
        self.file.as_ref()
    }

    pub fn resolve_file_path(&self, include_root: bool, cx: &App) -> Option<String> {
        if let Some(file) = self.file() {
            if file.path().file_name().is_none() || include_root || !file.is_in_visible_worktree(cx) {
                Some(file.full_path(cx).to_string_lossy().into_owned())
            } else {
                Some(file.path().display().to_owned())
            }
        } else {
            None
        }
    }

    pub fn words_in_range(&self, query: WordsQuery) -> BTreeMap<String, Range<Anchor>> {
        let query_str = query.fuzzy_contents;
        if query_str.is_some_and(str::is_empty) {
            return BTreeMap::default();
        }

        let classifier = CharClassifier::new(self.language.clone().map(|language| language.default_scope()));

        let mut query_ix = 0;
        let query_chars = query_str.map(|query| query.chars().collect::<Vec<_>>());
        let query_len = query_chars.as_ref().map_or(0, Vec::len);

        let mut words = BTreeMap::default();
        let mut current_word_start_ix = None;
        let mut chunk_ix = query.range.start;
        for chunk in self.chunks(query.range, LanguageAwareStyling { syntax: false, diagnostics: false }) {
            for (i, c) in chunk.text.char_indices() {
                let ix = chunk_ix + i;
                if classifier.is_word(c) {
                    if current_word_start_ix.is_none() {
                        current_word_start_ix = Some(ix);
                    }

                    if let Some(query_chars) = &query_chars
                        && query_ix < query_len
                        && c.to_lowercase().eq(query_chars[query_ix].to_lowercase())
                    {
                        query_ix += 1;
                    }
                    continue;
                } else if let Some(word_start) = current_word_start_ix.take()
                    && query_ix == query_len
                {
                    let word_range = self.anchor_before(word_start)..self.anchor_after(ix);
                    let mut word_text = self.text_for_range(word_start..ix).peekable();
                    let first_char = word_text.peek().and_then(|first_chunk| first_chunk.chars().next());
                    // Skip empty and "words" starting with digits as a heuristic to reduce useless completions
                    if !query.skip_digits || first_char.is_none_or(|first_char| !first_char.is_ascii_digit()) {
                        words.insert(word_text.collect(), word_range);
                    }
                }
                query_ix = 0;
            }
            chunk_ix += chunk.text.len();
        }

        words
    }
}

/// A configuration to use when producing styled text chunks.
#[derive(Clone, Copy)]
pub struct LanguageAwareStyling {
    /// Whether to highlight text chunks by their syntax.
    pub syntax: bool,
    /// Whether to highlight text chunks based on the diagnostics data.
    pub diagnostics: bool,
}

pub struct WordsQuery<'a> {
    /// Only returns words with all chars from the fuzzy string in them.
    pub fuzzy_contents: Option<&'a str>,
    /// Skips words that start with a digit.
    pub skip_digits: bool,
    /// Buffer offset range, to look for words.
    pub range: Range<usize>,
}

/// Whether an edit requesting autoindent gets it. Autoindent compares the
/// syntax before and after the edit, and a deferred buffer has no tree for the
/// pre-edit state, so its edits skip autoindent rather than force a parse.
/// The simple indent rule, for a buffer the lexer knows the brackets of:
/// a line keeps the indent of the line before, one more inside a bracket
/// opened there or after a line matching the language's
/// `increase_indent_pattern`, and a line that closes a bracket or matches a
/// decrease pattern goes back out.
fn bracket_indent_suggestions(
    text: &TextBufferSnapshot,
    tokens: &Tokens,
    config: &language_core::LanguageConfig,
    row_range: Range<u32>,
) -> Vec<Option<IndentSuggestion>> {
    let prev_non_blank_row = (0..row_range.start).rev().find(|row| !text.is_line_blank(*row));
    let rows = Point::new(prev_non_blank_row.unwrap_or(row_range.start), 0)..Point::new(row_range.end, 0);
    let indent_ranges = tokens
        .indent_ranges(rows.to_offset(text))
        .into_iter()
        .map(|range| {
            let end = if range.end == usize::MAX { Point::new(u32::MAX, 0) } else { range.end.to_point(text) };
            range.start.to_point(text)..end
        })
        .filter(|range| range.start.row != range.end.row)
        .collect::<Vec<_>>();
    let mut indent_change_rows = Vec::<(u32, Ordering)>::new();
    for_each_line(text, rows, |row, line| {
        let decreases = config.decrease_indent_pattern.as_ref().is_some_and(|regex| regex.is_match(line))
            || config
                .decrease_indent_patterns
                .iter()
                .any(|rule| rule.pattern.as_ref().is_some_and(|regex| regex.is_match(line)));
        if decreases {
            indent_change_rows.push((row, Ordering::Less));
        }
        if config.increase_indent_pattern.as_ref().is_some_and(|regex| regex.is_match(line)) {
            indent_change_rows.push((row + 1, Ordering::Greater));
        }
    });
    indent_suggestions(
        text,
        config,
        row_range,
        prev_non_blank_row,
        &indent_ranges,
        indent_change_rows,
        &FxHashMap::default(),
        &[],
    )
}

fn indent_suggestions(
    text: &TextBufferSnapshot,
    config: &language_core::LanguageConfig,
    row_range: Range<u32>,
    prev_non_blank_row: Option<u32>,
    indent_ranges: &[Range<Point>],
    indent_change_rows: Vec<(u32, Ordering)>,
    regex_outdent_map: &FxHashMap<u32, u32>,
    error_ranges: &[Range<Point>],
) -> Vec<Option<IndentSuggestion>> {
    let mut indent_changes = indent_change_rows.into_iter().peekable();
    let mut prev_row = if config.auto_indent_using_last_non_empty_line {
        prev_non_blank_row.unwrap_or(0)
    } else {
        row_range.start.saturating_sub(1)
    };

    let mut prev_row_start = Point::new(prev_row, indent_size_for_line(text, prev_row).len);
    row_range
        .map(move |row| {
            let row_start = Point::new(row, indent_size_for_line(text, row).len);

            let mut indent_from_prev_row = false;
            let mut outdent_from_prev_row = false;
            let mut outdent_to_row = u32::MAX;
            let mut from_regex = false;

            while let Some((indent_row, delta)) = indent_changes.peek() {
                match indent_row.cmp(&row) {
                    Ordering::Equal => match delta {
                        Ordering::Less => {
                            from_regex = true;
                            outdent_from_prev_row = true;
                        }
                        Ordering::Greater => {
                            indent_from_prev_row = true;
                            from_regex = true;
                        }
                        Ordering::Equal => {}
                    },

                    Ordering::Greater => break,
                    Ordering::Less => {}
                }

                indent_changes.next();
            }

            for range in indent_ranges {
                if range.start.row >= row {
                    break;
                }
                if range.start.row == prev_row && range.end > row_start {
                    indent_from_prev_row = true;
                }
                if range.end > prev_row_start && range.end <= row_start {
                    outdent_to_row = outdent_to_row.min(range.start.row);
                }
            }

            if let Some(basis_row) = regex_outdent_map.get(&row) {
                indent_from_prev_row = false;
                outdent_to_row = *basis_row;
                from_regex = true;
            }

            let within_error = error_ranges.iter().any(|e| e.start.row < row && e.end > row_start);

            let suggestion = if outdent_to_row == prev_row || (outdent_from_prev_row && indent_from_prev_row) {
                Some(IndentSuggestion {
                    basis_row: prev_row,
                    delta: Ordering::Equal,
                    within_error: within_error && !from_regex,
                    explicit_outdent: true,
                })
            } else if indent_from_prev_row {
                Some(IndentSuggestion {
                    basis_row: prev_row,
                    delta: Ordering::Greater,
                    within_error: within_error && !from_regex,
                    explicit_outdent: false,
                })
            } else if outdent_to_row < prev_row {
                Some(IndentSuggestion {
                    basis_row: outdent_to_row,
                    delta: Ordering::Equal,
                    within_error: within_error && !from_regex,
                    explicit_outdent: true,
                })
            } else if outdent_from_prev_row {
                Some(IndentSuggestion {
                    basis_row: prev_row,
                    delta: Ordering::Less,
                    within_error: within_error && !from_regex,
                    explicit_outdent: true,
                })
            } else if config.auto_indent_using_last_non_empty_line || !text.is_line_blank(prev_row) {
                Some(IndentSuggestion {
                    basis_row: prev_row,
                    delta: Ordering::Equal,
                    within_error: within_error && !from_regex,
                    explicit_outdent: false,
                })
            } else {
                None
            };

            prev_row = row;
            prev_row_start = row_start;
            suggestion
        })
        .collect()
}

/// Invokes the callback for each line of text in the range, without allocating a string per line.
fn for_each_line(text: &TextBufferSnapshot, range: Range<Point>, mut callback: impl FnMut(u32, &str)) {
    let mut line = String::new();
    let mut row = range.start.row;
    for chunk in text.as_rope().chunks_in_range(range.to_offset(text)).chain(["\n"]) {
        for (newline_ix, piece) in chunk.split('\n').enumerate() {
            if newline_ix > 0 {
                callback(row, &line);
                row += 1;
                line.clear();
            }
            line.push_str(piece);
        }
    }
}

/// Whether a buffer empties itself when its file changes on disk: a clean
/// buffer follows its file's deletion (`was_present` and now `is_deleted`).
const fn clears_on_file_deletion(was_present: bool, is_deleted: bool, was_dirty: bool) -> bool {
    was_present && is_deleted && !was_dirty
}

fn indent_size_for_line(text: &text::BufferSnapshot, row: u32) -> IndentSize {
    indent_size_for_text(text.chars_at(Point::new(row, 0)))
}

fn indent_size_for_text(text: impl Iterator<Item = char>) -> IndentSize {
    let mut result = IndentSize::spaces(0);
    for c in text {
        let kind = match c {
            ' ' => IndentKind::Space,
            '\t' => IndentKind::Tab,
            _ => break,
        };
        if result.len == 0 {
            result.kind = kind;
        }
        result.len += 1;
    }
    result
}

impl Clone for BufferSnapshot {
    fn clone(&self) -> Self {
        Self {
            text: self.text.clone(),
            file: self.file.clone(),
            diagnostics: self.diagnostics.clone(),
            language: self.language.clone(),
            lexer_tokens: self.lexer_tokens.clone(),
            language_registry: self.language_registry.clone(),
            non_text_state_update_count: self.non_text_state_update_count,
            capability: self.capability,
            settings: Arc::clone(&self.settings),
        }
    }
}

impl Deref for BufferSnapshot {
    type Target = text::BufferSnapshot;

    fn deref(&self) -> &Self::Target {
        &self.text
    }
}

unsafe impl Send for BufferChunks<'_> {}

impl<'a> BufferChunks<'a> {
    fn new(
        text: &'a Rope,
        range: Range<usize>,
        runs: Option<Vec<HighlightRun>>,
        diagnostics: bool,
        buffer_snapshot: Option<&'a BufferSnapshot>,
    ) -> Self {
        let diagnostic_endpoints = diagnostics.then(|| Vec::new().into_iter().peekable());
        let chunks = text.chunks_in_range(range.clone());

        let mut this = BufferChunks {
            range,
            buffer_snapshot,
            chunks,
            diagnostic_endpoints,
            error_depth: 0,
            warning_depth: 0,
            information_depth: 0,
            hint_depth: 0,
            unnecessary_depth: 0,
            underline: true,
            highlights: runs.map(|runs| HighlightRuns { runs, ix: 0 }),
        };
        this.initialize_diagnostic_endpoints();
        this
    }

    /// Seeks to the given byte offset in the buffer.
    pub fn seek(&mut self, range: Range<usize>) {
        let old_range = mem::replace(&mut self.range, range.clone());
        self.chunks.set_range(self.range.clone());
        if let Some(highlights) = self.highlights.as_mut() {
            if old_range.start <= self.range.start && old_range.end >= self.range.end {
                highlights.ix = highlights.runs.partition_point(|(run_range, _)| run_range.end <= range.start);
            } else if let Some(runs) = self.buffer_snapshot.and_then(|snapshot| snapshot.highlight_runs(range)) {
                *highlights = HighlightRuns { runs, ix: 0 };
            }
        }
        self.initialize_diagnostic_endpoints();
    }

    fn initialize_diagnostic_endpoints(&mut self) {
        if let Some(diagnostics) = self.diagnostic_endpoints.as_mut()
            && let Some(buffer) = self.buffer_snapshot
        {
            let mut diagnostic_endpoints = Vec::new();
            for entry in buffer.diagnostics_in_range::<_, usize>(self.range.clone(), false) {
                diagnostic_endpoints.push(DiagnosticEndpoint {
                    offset: entry.range.start,
                    is_start: true,
                    severity: entry.diagnostic.severity,
                    is_unnecessary: entry.diagnostic.is_unnecessary,
                    underline: entry.diagnostic.underline,
                });
                diagnostic_endpoints.push(DiagnosticEndpoint {
                    offset: entry.range.end,
                    is_start: false,
                    severity: entry.diagnostic.severity,
                    is_unnecessary: entry.diagnostic.is_unnecessary,
                    underline: entry.diagnostic.underline,
                });
            }
            diagnostic_endpoints.sort_unstable_by_key(|endpoint| (endpoint.offset, !endpoint.is_start));
            *diagnostics = diagnostic_endpoints.into_iter().peekable();
            self.hint_depth = 0;
            self.error_depth = 0;
            self.warning_depth = 0;
            self.information_depth = 0;
            self.unnecessary_depth = 0;
        }
    }

    /// The current byte offset in the buffer.
    pub const fn offset(&self) -> usize {
        self.range.start
    }

    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }

    const fn update_diagnostic_depths(&mut self, endpoint: DiagnosticEndpoint) {
        let depth = match endpoint.severity {
            DiagnosticSeverity::ERROR => &mut self.error_depth,
            DiagnosticSeverity::WARNING => &mut self.warning_depth,
            DiagnosticSeverity::INFORMATION => &mut self.information_depth,
            DiagnosticSeverity::HINT => &mut self.hint_depth,
            _ => return,
        };
        if endpoint.is_start {
            *depth += 1;
        } else {
            *depth -= 1;
        }

        if endpoint.is_unnecessary {
            if endpoint.is_start {
                self.unnecessary_depth += 1;
            } else {
                self.unnecessary_depth -= 1;
            }
        }
    }

    const fn current_diagnostic_severity(&self) -> Option<DiagnosticSeverity> {
        if self.error_depth > 0 {
            Some(DiagnosticSeverity::ERROR)
        } else if self.warning_depth > 0 {
            Some(DiagnosticSeverity::WARNING)
        } else if self.information_depth > 0 {
            Some(DiagnosticSeverity::INFORMATION)
        } else if self.hint_depth > 0 {
            Some(DiagnosticSeverity::HINT)
        } else {
            None
        }
    }

    const fn current_code_is_unnecessary(&self) -> bool {
        self.unnecessary_depth > 0
    }
}

impl<'a> Iterator for BufferChunks<'a> {
    type Item = Chunk<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut next_run_start = usize::MAX;
        let mut next_diagnostic_endpoint = usize::MAX;

        if let Some(highlights) = self.highlights.as_mut() {
            while highlights.runs.get(highlights.ix).is_some_and(|(run_range, _)| run_range.end <= self.range.start) {
                highlights.ix += 1;
            }
            if let Some((run_range, _)) = highlights.runs.get(highlights.ix)
                && self.range.start < run_range.start
            {
                next_run_start = run_range.start;
            }
        }

        let mut diagnostic_endpoints = mem::take(&mut self.diagnostic_endpoints);
        if let Some(diagnostic_endpoints) = diagnostic_endpoints.as_mut() {
            while let Some(endpoint) = diagnostic_endpoints.peek().copied() {
                if endpoint.offset <= self.range.start {
                    self.update_diagnostic_depths(endpoint);
                    diagnostic_endpoints.next();
                    self.underline = endpoint.underline;
                } else {
                    next_diagnostic_endpoint = endpoint.offset;
                    break;
                }
            }
        }
        self.diagnostic_endpoints = diagnostic_endpoints;

        if let Some(ChunkBitmaps { text: chunk, chars: chars_map, tabs, newlines }) = self.chunks.peek_with_bitmaps() {
            let chunk_start = self.range.start;
            let mut chunk_end = (self.chunks.offset() + chunk.len()).min(next_run_start).min(next_diagnostic_endpoint);
            let run = self
                .highlights
                .as_ref()
                .and_then(|highlights| highlights.runs.get(highlights.ix))
                .filter(|(run_range, _)| run_range.start <= chunk_start);
            if let Some((run_range, _)) = run {
                chunk_end = chunk_end.min(run_range.end);
            }
            let highlight_id = run.map(|(_, highlight_id)| *highlight_id);
            let bit_start = chunk_start - self.chunks.offset();
            let bit_end = chunk_end - self.chunks.offset();

            let slice = &chunk[bit_start..bit_end];

            let mask = 1_u128.unbounded_shl((bit_end - bit_start) as u32).wrapping_sub(1);
            let tabs = (tabs >> bit_start) & mask;
            let chars = (chars_map >> bit_start) & mask;
            let newlines = (newlines >> bit_start) & mask;

            self.range.start = chunk_end;
            if self.range.start == self.chunks.offset() + chunk.len() {
                self.chunks.next().expect("chunk exists at current offset");
            }

            Some(Chunk {
                text: slice,
                syntax_highlight_id: highlight_id,
                underline: self.underline,
                diagnostic_severity: self.current_diagnostic_severity(),
                is_unnecessary: self.current_code_is_unnecessary(),
                tabs,
                chars,
                newlines,
                ..Chunk::default()
            })
        } else {
            None
        }
    }
}

impl IndentSize {
    /// Returns an [`IndentSize`] representing the given spaces.
    pub const fn spaces(len: u32) -> Self {
        Self { len, kind: IndentKind::Space }
    }

    /// Returns an [`IndentSize`] representing a tab.
    pub const fn tab() -> Self {
        Self { len: 1, kind: IndentKind::Tab }
    }

    /// An iterator over the characters represented by this [`IndentSize`].
    pub fn chars(&self) -> impl Iterator<Item = char> {
        iter::repeat_n(self.char(), self.len as usize)
    }

    /// The character representation of this [`IndentSize`].
    const fn char(self) -> char {
        match self.kind {
            IndentKind::Space => ' ',
            IndentKind::Tab => '\t',
        }
    }

    /// Consumes the current [`IndentSize`] and returns a new one that has
    /// been shrunk or enlarged by the given size along the given direction.
    fn with_delta(mut self, direction: Ordering, size: IndentSize) -> Self {
        match direction {
            Ordering::Less => {
                if self.kind == size.kind && self.len >= size.len {
                    self.len -= size.len;
                }
            }
            Ordering::Equal => {}
            Ordering::Greater => {
                if self.len == 0 {
                    self = size;
                } else if self.kind == size.kind {
                    self.len += size.len;
                }
            }
        }
        self
    }

    /// Returns the number of indentation characters to remove when outdenting to the
    /// previous editor tab stop.
    pub const fn outdent_len(self, tab_size: NonZeroU32) -> u32 {
        if self.len == 0 {
            return 0;
        }

        match self.kind {
            IndentKind::Space => {
                let tab_size = tab_size.get();
                let columns_to_prev_tab_stop = self.len % tab_size;
                if columns_to_prev_tab_stop == 0 { tab_size } else { columns_to_prev_tab_stop }
            }
            IndentKind::Tab => 1,
        }
    }
}

fn contiguous_ranges(values: impl Iterator<Item = u32>, max_len: usize) -> impl Iterator<Item = Range<u32>> {
    let mut values = values;
    let mut current_range: Option<Range<u32>> = None;
    iter::from_fn(move || {
        loop {
            if let Some(value) = values.next() {
                if let Some(range) = &mut current_range
                    && value == range.end
                    && range.len() < max_len
                {
                    range.end += 1;
                    continue;
                }

                let prev_range = current_range.clone();
                current_range = Some(value..(value + 1));
                if prev_range.is_some() {
                    return prev_range;
                }
            } else {
                return current_range.take();
            }
        }
    })
}

/// Find all of the ranges of whitespace that occur at the ends of lines
/// in the given rope.
///
/// This could also be done with a regex search, but this implementation
/// avoids copying text.
/// Returns the byte ranges of trailing whitespace at the end of each line.
///
/// When `row_ranges` is `Some`, only lines whose row falls within one of the ranges are
/// included. The single pass keeps filtering cheap, avoiding collecting every range up front.
fn trailing_whitespace_ranges(rope: &Rope, row_ranges: Option<&[Range<u32>]>) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();

    let is_row_included = |row: u32| match row_ranges {
        Some(row_ranges) => row_ranges.iter().any(|range| range.contains(&row)),
        None => true,
    };

    let mut offset = 0;
    let mut current_row: u32 = 0;
    let mut prev_row: Option<u32> = None;
    let mut prev_chunk_trailing_whitespace_range = 0..0;
    for chunk in rope.chunks() {
        let mut prev_line_trailing_whitespace_range = 0..0;
        for (i, line) in chunk.split('\n').enumerate() {
            let line_end_offset = offset + line.len();
            let trimmed_line_len = line.trim_end_matches([' ', '\t']).len();
            let mut trailing_whitespace_range = (offset + trimmed_line_len)..line_end_offset;

            if i == 0 && trimmed_line_len == 0 {
                trailing_whitespace_range.start = prev_chunk_trailing_whitespace_range.start;
            }
            if let Some(row) = prev_row
                && !prev_line_trailing_whitespace_range.is_empty()
                && is_row_included(row)
            {
                ranges.push(prev_line_trailing_whitespace_range);
            }

            prev_row = Some(current_row);
            offset = line_end_offset + 1;
            current_row += 1;
            prev_line_trailing_whitespace_range = trailing_whitespace_range;
        }

        offset -= 1;
        current_row -= 1;
        prev_chunk_trailing_whitespace_range = prev_line_trailing_whitespace_range;
    }

    if !prev_chunk_trailing_whitespace_range.is_empty() && is_row_included(current_row) {
        ranges.push(prev_chunk_trailing_whitespace_range);
    }

    ranges
}

/// For each heading, given as its offset and level in order: how many headings
/// it is nested under, and where its section ends (before the next heading
/// that is not deeper; `None` at the end of the text).
fn heading_tree(headings: &[(usize, usize)]) -> Vec<(usize, Option<usize>)> {
    let mut parents = Vec::<usize>::new();
    let mut tree = Vec::with_capacity(headings.len());
    for (ix, (_, level)) in headings.iter().enumerate() {
        parents.retain(|parent| parent < level);
        let end = headings[ix + 1..]
            .iter()
            .find(|(_, next_level)| next_level <= level)
            .map(|(next, _)| next.saturating_sub(1));
        tree.push((parents.len(), end));
        parents.push(*level);
    }
    tree
}

#[cfg(test)]
mod heading_tests {
    use super::heading_tree;

    #[test]
    fn heading_tree_nests_by_level_and_ends_before_the_next_not_deeper() {
        // # a / ## b / ### c / ## d / # e
        let tree = heading_tree(&[(0, 1), (10, 2), (20, 3), (30, 2), (40, 1)]);
        assert_eq!(tree, [(0, Some(39)), (1, Some(29)), (2, Some(29)), (1, Some(39)), (0, None)]);
        // A skipped level still nests one deep.
        assert_eq!(heading_tree(&[(0, 1), (5, 3)]), [(0, None), (1, None)]);
        assert_eq!(heading_tree(&[]), []);
    }
}

#[cfg(test)]
mod file_deletion_tests {
    use super::clears_on_file_deletion;

    #[test]
    fn clears_on_file_deletion_works() {
        assert!(clears_on_file_deletion(true, true, false));
        // Unsaved edits are kept, so they can be saved to recreate the file.
        assert!(!clears_on_file_deletion(true, true, true));
        // Only a file that was on disk can be deleted from it (not a new or
        // already deleted one), and only a deletion clears.
        assert!(!clears_on_file_deletion(false, true, false));
        assert!(!clears_on_file_deletion(true, false, false));
    }
}

#[cfg(test)]
mod indent_tests {
    use std::cmp::Ordering;

    use language_core::LanguageConfig;
    use text::Buffer as TextBuffer;
    use text::BufferId;

    use super::bracket_indent_suggestions;
    use super::for_each_line;
    use crate::lexer_tokens::Tokens;

    /// The basis row and change of each row from `first_row` on.
    fn suggestions(grammar: &str, config: &LanguageConfig, source: &str, first_row: u32) -> Vec<(u32, Ordering)> {
        let buffer = TextBuffer::new(BufferId::new(1).unwrap(), source);
        let text = buffer.snapshot();
        let tokens = Tokens::new(lexer::grammar(grammar).unwrap(), source);
        bracket_indent_suggestions(text, &tokens, config, first_row..text.max_point().row + 1)
            .into_iter()
            .map(|suggestion| suggestion.map(|suggestion| (suggestion.basis_row, suggestion.delta)).unwrap())
            .collect()
    }

    #[test]
    fn brackets_indent_and_outdent() {
        let config = LanguageConfig::default();
        let rows = |source| suggestions("rust", &config, source, 1);
        assert_eq!(rows("fn f() {\n\n}"), [(0, Ordering::Greater), (0, Ordering::Equal)]);
        // An unclosed bracket indents too; one in a string or closed on its line does not.
        assert_eq!(rows("f(\n"), [(0, Ordering::Greater)]);
        assert_eq!(rows("let s = \"(\";\n"), [(0, Ordering::Equal)]);
        assert_eq!(rows("f(a);\n"), [(0, Ordering::Equal)]);
        // Nested: the inner closer returns to the row that opened it.
        assert_eq!(
            rows("a {\n    b(\n        c\n    )\n}"),
            [(0, Ordering::Greater), (1, Ordering::Greater), (1, Ordering::Equal), (0, Ordering::Equal)]
        );
    }

    #[test]
    fn patterns_indent_and_outdent() {
        let config = LanguageConfig {
            increase_indent_pattern: Some(regex::Regex::new(r":\s*$").unwrap()),
            decrease_indent_pattern: Some(regex::Regex::new(r"^\s*else\b").unwrap()),
            ..LanguageConfig::default()
        };
        let rows = |source| suggestions("python", &config, source, 1);
        assert_eq!(rows("if x:\n"), [(0, Ordering::Greater)]);
        assert_eq!(
            rows("if x:\n    y\nelse:\n"),
            [(0, Ordering::Greater), (1, Ordering::Less), (2, Ordering::Greater)]
        );
        // Right after the line that indents, the two cancel out.
        assert_eq!(rows("if x:\nelse:"), [(0, Ordering::Equal)]);
    }

    #[test]
    fn for_each_line_reports_rows() {
        let buffer = TextBuffer::new(BufferId::new(1).unwrap(), "a\nbc\n\nd");
        let text = buffer.snapshot();
        let mut lines = Vec::new();
        for_each_line(text, rope::Point::new(1, 0)..rope::Point::new(3, 0), |row, line| {
            lines.push((row, line.to_owned()));
        });
        assert_eq!(lines, [(1, "bc".to_owned()), (2, String::new()), (3, String::new())]);
    }
}
