use std::collections::hash_map;
use std::fmt;
use std::fmt::Debug;
use std::fmt::Formatter;
use std::ops::Range;
use std::sync::Arc;

use exception::Exception;
use exception::exception;
use futures::future::Shared;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::Task;
use language::Buffer;
use language::row_chunk::RowChunk;
use language::row_chunk::RowChunks;
use lsp::LSP_REQUEST_TIMEOUT;
use lsp::LanguageServerId;
use lsp_types::request::InlayHintResolveRequest;
use rope::Point;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use text::Anchor;
use text::BufferSnapshot;
use text::ToOffset as _;

use crate::InlayHint;
use crate::InlayId;
use crate::LspStore;
use crate::LspStoreEvent;
use crate::ResolveState;
use crate::lsp_store::lsp_command::InlayHints;

pub type CacheInlayHints = FxHashMap<LanguageServerId, Vec<(InlayId, InlayHint)>>;
pub(crate) type CacheInlayHintsTask = Shared<Task<Result<CacheInlayHints, Arc<Exception>>>>;

pub(super) fn hints_in_range(
    mut hints: Vec<InlayHint>,
    range: &Range<Anchor>,
    snapshot: &BufferSnapshot,
) -> Vec<InlayHint> {
    if !range.start.is_valid(snapshot) || !range.end.is_valid(snapshot) {
        return Vec::new();
    }
    let start = range.start.to_offset(snapshot);
    let end = range.end.to_offset(snapshot);
    let inclusive_end = end == snapshot.len();
    hints.retain(|hint| {
        if !hint.position.is_valid(snapshot) {
            return false;
        }
        let offset = hint.position.to_offset(snapshot);
        let before_end = if inclusive_end { offset <= end } else { offset < end };
        offset >= start && before_end
    });
    hints
}

/// How to treat cached entries when querying for new inlay hints.
#[derive(Debug, Clone, Copy)]
pub enum InvalidationStrategy {
    /// Server `workspace/inlayHint/refresh`: re-query everything and invalidate the cache, without
    /// needing an instant update; expected only on server-internal state changes.
    RefreshRequested { server_id: LanguageServerId },
    /// No one can tell which files' hints are unaffected, so invalidate and re-query all, debounced
    /// against fast keystroke sequences.
    BufferEdited,
    /// File opened, excerpt added or scrolled: no invalidation, new hints are added to the cache.
    /// Toggles and per-kind settings also land here, using the cache to decide what is displayed.
    None,
}

impl InvalidationStrategy {
    pub const fn should_invalidate(&self) -> bool {
        matches!(self, InvalidationStrategy::RefreshRequested { .. } | InvalidationStrategy::BufferEdited)
    }
}

pub(super) struct BufferInlayHints {
    chunks: RowChunks,
    hints_by_chunks: Vec<Option<CacheInlayHints>>,
    fetches_by_chunks: Vec<Option<CacheInlayHintsTask>>,
    hints_by_id: FxHashMap<InlayId, HintForId>,
    pending_refreshes: FxHashSet<LanguageServerId>,
    work_end_refreshes: FxHashSet<LanguageServerId>,
    pub(super) fetched_servers: FxHashSet<LanguageServerId>,
    pub(super) hint_resolves: FxHashMap<InlayId, Shared<Task<Option<InlayHint>>>>,
}

#[derive(Debug, Clone, Copy)]
struct HintForId {
    chunk_id: usize,
    server_id: LanguageServerId,
    position: usize,
}

impl Debug for BufferInlayHints {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("BufferInlayHints")
            .field("buffer_chunks", &self.chunks)
            .field("hints_by_chunks", &self.hints_by_chunks)
            .field("fetches_by_chunks", &self.fetches_by_chunks)
            .field("hints_by_id", &self.hints_by_id)
            .finish_non_exhaustive()
    }
}

const MAX_ROWS_IN_A_CHUNK: u32 = 50;

impl BufferInlayHints {
    pub(super) fn new(buffer: &Entity<Buffer>, cx: &App) -> Self {
        let chunks = RowChunks::new(buffer.read(cx).as_text_snapshot(), MAX_ROWS_IN_A_CHUNK);

        Self {
            hints_by_chunks: vec![None; chunks.len()],
            fetches_by_chunks: vec![None; chunks.len()],
            pending_refreshes: FxHashSet::default(),
            work_end_refreshes: FxHashSet::default(),
            fetched_servers: FxHashSet::default(),
            hints_by_id: FxHashMap::default(),
            hint_resolves: FxHashMap::default(),
            chunks,
        }
    }

    pub(super) fn applicable_chunks(&self, ranges: &[Range<Point>]) -> impl Iterator<Item = RowChunk> {
        self.chunks.applicable_chunks(ranges)
    }

    pub(super) fn cached_hints(&self, chunk: &RowChunk) -> Option<&CacheInlayHints> {
        self.hints_by_chunks[chunk.id].as_ref()
    }

    pub(super) fn fetched_hints(&mut self, chunk: &RowChunk) -> &mut Option<CacheInlayHintsTask> {
        &mut self.fetches_by_chunks[chunk.id]
    }

    pub(super) fn remove_server_data(&mut self, for_server: LanguageServerId) {
        self.remove_hints_for_server(for_server);
        self.pending_refreshes.remove(&for_server);
        self.work_end_refreshes.remove(&for_server);
    }

    pub(super) fn cached_hint(&self, id: InlayId) -> Option<&InlayHint> {
        let hint_for_id = self.hints_by_id.get(&id)?;
        if self.pending_refreshes.contains(&hint_for_id.server_id) {
            return None;
        }
        let (_, hint) = self
            .hints_by_chunks
            .get(hint_for_id.chunk_id)?
            .as_ref()?
            .get(&hint_for_id.server_id)?
            .get(hint_for_id.position)?;
        Some(hint)
    }

    fn mark_refresh_pending(&mut self, server_id: LanguageServerId) {
        self.pending_refreshes.insert(server_id);
        self.work_end_refreshes.insert(server_id);
    }

    /// Servers like rust-analyzer report work (e.g. flycheck) on every save, so refresh at most once per
    /// server until the buffer changes; explicit refreshes count too, as they make this redundant.
    fn mark_refresh_pending_on_work_end(&mut self, server_id: LanguageServerId) -> bool {
        if self.work_end_refreshes.insert(server_id) {
            self.pending_refreshes.insert(server_id);
            true
        } else {
            false
        }
    }

    pub(super) fn clear(&mut self) {
        self.hints_by_chunks = vec![None; self.chunks.len()];
        self.fetches_by_chunks = vec![None; self.chunks.len()];
        self.hints_by_id.clear();
        self.hint_resolves.clear();
        self.pending_refreshes.clear();
        self.work_end_refreshes.clear();
        self.fetched_servers.clear();
    }

    pub(super) fn insert_new_hints(
        &mut self,
        chunk: RowChunk,
        server_id: LanguageServerId,
        new_hints: Vec<(InlayId, InlayHint)>,
    ) {
        let chunk_hints = self.hints_by_chunks[chunk.id].get_or_insert_default();

        // A response covers the whole chunk, so it replaces the server's cached hints there; otherwise a
        // concurrent fetch (e.g. refresh mid-fetch) appends duplicates under fresh ids.
        for (stale_id, _) in chunk_hints.remove(&server_id).into_iter().flatten() {
            self.hints_by_id.remove(&stale_id);
            self.hint_resolves.remove(&stale_id);
        }
        let mut inserted_hints = Vec::with_capacity(new_hints.len());
        for (id, new_hint) in new_hints {
            if let hash_map::Entry::Vacant(vacant_entry) = self.hints_by_id.entry(id) {
                vacant_entry.insert(HintForId { chunk_id: chunk.id, server_id, position: inserted_hints.len() });
                inserted_hints.push((id, new_hint));
            }
        }
        chunk_hints.insert(server_id, inserted_hints);
        *self.fetched_hints(&chunk) = None;
    }

    pub(super) fn hint_for_id(&mut self, id: InlayId) -> Option<&mut InlayHint> {
        let hint_for_id = self.hints_by_id.get(&id)?;
        let (_, hint) = self
            .hints_by_chunks
            .get_mut(hint_for_id.chunk_id)?
            .as_mut()?
            .get_mut(&hint_for_id.server_id)?
            .get_mut(hint_for_id.position)?;
        Some(hint)
    }

    /// Only the first query after [`LspStore::refresh_inlay_hints`] invalidates; concurrent queriers share its
    /// re-fetch.
    pub(crate) fn invalidate_for_server_refresh(&mut self, for_server: LanguageServerId) -> bool {
        if !self.pending_refreshes.remove(&for_server) {
            return false;
        }

        self.remove_hints_for_server(for_server);
        true
    }

    pub(crate) fn invalidate_for_chunk(&mut self, chunk: RowChunk) {
        self.fetches_by_chunks[chunk.id] = None;
        if let Some(hints_by_server) = self.hints_by_chunks[chunk.id].take() {
            for (hint_id, _) in hints_by_server.into_values().flatten() {
                self.hints_by_id.remove(&hint_id);
                self.hint_resolves.remove(&hint_id);
            }
        }
    }

    fn remove_hints_for_server(&mut self, for_server: LanguageServerId) {
        for (chunk_id, chunk_data) in self.hints_by_chunks.iter_mut().enumerate() {
            if let Some(removed_hints) = chunk_data.as_mut().and_then(|chunk_data| chunk_data.remove(&for_server)) {
                for (id, _) in removed_hints {
                    self.hints_by_id.remove(&id);
                    self.hint_resolves.remove(&id);
                }
                self.fetches_by_chunks[chunk_id] = None;
            }
        }
        self.fetched_servers.remove(&for_server);
    }
}

impl LspStore {
    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    pub(super) fn resolve_inlay_hint(
        &self,
        mut hint: InlayHint,
        buffer: Entity<Buffer>,
        server_id: LanguageServerId,
        cx: &mut Context<Self>,
    ) -> Task<Result<InlayHint, Exception>> {
        if !self.text_document_capability_matches_for_server(
            &buffer,
            server_id,
            "textDocument/inlayHint",
            |capabilities| InlayHints::can_resolve_inlays(capabilities.server_capabilities),
            cx,
        ) {
            hint.resolve_state = ResolveState::Resolved;
            return Task::ready(Ok(hint));
        }

        let Some(lang_server) = buffer.update(cx, |buffer, cx| {
            self.language_server_for_local_buffer(buffer, server_id, cx).map(|(_, server)| Arc::clone(server))
        }) else {
            return Task::ready(Ok(hint));
        };
        let buffer_snapshot = buffer.read(cx).snapshot();
        let request_timeout = LSP_REQUEST_TIMEOUT;
        let origin_position = hint.position;
        cx.background_spawn(async move {
            let resolve_task = lang_server.request::<InlayHintResolveRequest>(
                InlayHints::project_to_lsp_hint(hint, &buffer_snapshot)?,
                request_timeout,
            );
            let resolved_hint = resolve_task
                .await
                .into_response()
                .map_err(|error| exception!("inlay hint resolve LSP request", source = error))?;
            InlayHints::lsp_to_project_hint(
                resolved_hint,
                origin_position,
                &buffer_snapshot,
                server_id,
                ResolveState::Resolved,
                false,
            )
        })
    }

    /// Marks the server's inlay hints as refresh-pending in every buffer, to be
    /// invalidated by the next query, and notifies the observers.
    pub(super) fn refresh_inlay_hints(&mut self, server_id: LanguageServerId, cx: &mut Context<Self>) {
        self.mark_inlay_hints_refresh_pending(server_id, cx);
    }

    fn mark_inlay_hints_refresh_pending(&mut self, server_id: LanguageServerId, cx: &mut Context<Self>) {
        for lsp_data in self.lsp_data.values_mut() {
            lsp_data.inlay_hints.mark_refresh_pending(server_id);
        }
        cx.emit(LspStoreEvent::RefreshInlayHints { server_id });
    }

    /// Same as [`Self::mark_inlay_hints_refresh_pending`], but rate-limited per server
    /// via [`BufferInlayHints::mark_refresh_pending_on_work_end`].
    pub(super) fn refresh_inlay_hints_on_work_end(&mut self, server_id: LanguageServerId, cx: &mut Context<Self>) {
        let mut marked = false;
        for lsp_data in self.lsp_data.values_mut() {
            marked |= lsp_data.inlay_hints.mark_refresh_pending_on_work_end(server_id);
        }
        if marked {
            cx.emit(LspStoreEvent::RefreshInlayHints { server_id });
        }
    }
}
