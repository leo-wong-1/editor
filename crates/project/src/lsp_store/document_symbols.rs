use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context as _;
use futures::FutureExt as _;
use futures::future::Shared;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::Task;
use language::Buffer;
use language::BufferSnapshot;
use language::OutlineItem;
use lsp::LanguageServerId;
use rope::PointUtf16;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use sum_tree::Bias;
use text::Anchor;

use crate::DocumentSymbol;
use crate::lsp_store::LspStore;
use crate::lsp_store::LspStoreEvent;
use crate::lsp_store::RunningFetch;
use crate::lsp_store::lsp_command::GetDocumentSymbols;
use crate::lsp_store::missing_servers_to_query;
use crate::lsp_store::next_lsp_fetch_id;

type DocumentSymbolsTask = Shared<Task<Result<Vec<OutlineItem<Anchor>>, Arc<anyhow::Error>>>>;

#[derive(Debug, Default)]
pub(super) struct DocumentSymbolsData {
    symbols: FxHashMap<LanguageServerId, Vec<OutlineItem<Anchor>>>,
    fetched_servers: FxHashSet<LanguageServerId>,
    symbols_update: Option<RunningFetch<DocumentSymbolsTask>>,
}

impl DocumentSymbolsData {
    pub(super) fn remove_server_data(&mut self, for_server: LanguageServerId) {
        self.symbols.remove(&for_server);
        self.fetched_servers.remove(&for_server);
        RunningFetch::discard_if_queried(&mut self.symbols_update, for_server);
    }

    fn evict(&mut self, for_server: Option<LanguageServerId>) {
        if let Some(server_id) = for_server {
            self.remove_server_data(server_id);
        } else {
            self.symbols.clear();
            self.fetched_servers.clear();
            self.symbols_update = None;
        }
    }
}

impl LspStore {
    pub(super) fn refresh_document_symbols(&mut self, for_server: Option<LanguageServerId>, cx: &mut Context<Self>) {
        for lsp_data in self.lsp_data.values_mut() {
            if let Some(document_symbols) = &mut lsp_data.document_symbols {
                document_symbols.evict(for_server);
            }
        }

        cx.emit(LspStoreEvent::RefreshDocumentSymbols { server_id: for_server });
    }

    /// Cached per buffer version and deduped in flight; items carry no highlights, callers apply them
    /// from lexer tokens and the active theme.
    pub fn fetch_document_symbols(
        &mut self,
        buffer: &Entity<Buffer>,
        cx: &mut Context<Self>,
    ) -> Task<Vec<OutlineItem<Anchor>>> {
        let version_queried_for = buffer.read(cx).version();
        let buffer_id = buffer.read(cx).buffer_id();

        let current_servers = self.language_server_ids_for_request(buffer, &GetDocumentSymbols, cx);

        let mut servers_to_query = None;
        if let Some(lsp_data) = self.current_lsp_data(buffer_id) {
            if !version_queried_for.changed_since(&lsp_data.buffer_version)
                && let Some(cached) = &mut lsp_data.document_symbols
            {
                if let Some(missing_servers) =
                    missing_servers_to_query(&mut cached.symbols, &mut cached.fetched_servers, &current_servers)
                {
                    servers_to_query = Some(missing_servers);
                } else {
                    let snapshot = buffer.read(cx).snapshot();
                    return Task::ready({
                        let mut symbols = cached
                            .symbols
                            .values()
                            .flatten()
                            .collect::<FxHashSet<_>>()
                            .into_iter()
                            .cloned()
                            .collect::<Vec<_>>();
                        symbols.sort_by(|a, b| a.range.start.cmp(&b.range.start, &snapshot));
                        symbols
                    });
                }
            }
            if let Some(document_symbols) = &lsp_data.document_symbols
                && let Some(running) = &document_symbols.symbols_update
                && !version_queried_for.changed_since(&running.version)
                && servers_to_query.as_ref().is_none_or(|missing| missing.is_subset(&running.servers))
            {
                let running = running.task.clone();
                return cx.background_spawn(async move {
                    match running.await {
                        Ok(symbols) => symbols,
                        Err(error) => {
                            log::error!("{error:#}");
                            Vec::default()
                        }
                    }
                });
            }
        }

        let doc_symbols_data = self.latest_lsp_data(buffer, cx).document_symbols.get_or_insert_default();
        let fetch_id = next_lsp_fetch_id();
        let queried_servers = servers_to_query.clone().unwrap_or_else(|| current_servers.clone());
        let buffer = buffer.clone();
        let query_version = version_queried_for.clone();
        let new_task = cx
            .spawn({
                let queried_servers = queried_servers.clone();
                async move |lsp_store, cx| {
                    cx.background_executor().timer(Duration::from_millis(30)).await;

                    let fetched = lsp_store
                        .update(cx, |lsp_store, cx| {
                            lsp_store.fetch_document_symbols_for_buffer(&buffer, servers_to_query.as_ref(), cx)
                        })
                        .map_err(Arc::new)?
                        .await
                        .context("fetching document symbols")
                        .map_err(Arc::new);

                    let fetched = match fetched {
                        Ok(fetched) => fetched,
                        Err(e) => {
                            lsp_store
                                .update(cx, |lsp_store, _| {
                                    if let Some(lsp_data) = lsp_store.lsp_data.get_mut(&buffer_id)
                                        && let Some(document_symbols) = &mut lsp_data.document_symbols
                                    {
                                        RunningFetch::take_finished(&mut document_symbols.symbols_update, fetch_id);
                                    }
                                })
                                .ok();
                            return Err(e);
                        }
                    };

                    lsp_store
                        .update(cx, |lsp_store, cx| {
                            let snapshot = buffer.read(cx).snapshot();
                            let lsp_data = lsp_store.latest_lsp_data(&buffer, cx);
                            let doc_symbols = lsp_data.document_symbols.get_or_insert_default();

                            if RunningFetch::take_finished(&mut doc_symbols.symbols_update, fetch_id)
                                && let Some(fetched_symbols) = fetched
                            {
                                let converted = fetched_symbols
                                    .iter()
                                    .map(|(&server_id, symbols)| {
                                        let mut items = Vec::new();
                                        flatten_document_symbols(symbols, &snapshot, 0, &mut items);
                                        (server_id, items)
                                    })
                                    .collect();
                                if lsp_data.buffer_version == query_version {
                                    doc_symbols.symbols.extend(converted);
                                    doc_symbols.fetched_servers.extend(queried_servers);
                                } else if !lsp_data.buffer_version.changed_since(&query_version) {
                                    lsp_data.buffer_version = query_version;
                                    doc_symbols.symbols = converted;
                                    doc_symbols.fetched_servers = queried_servers;
                                }
                            }
                            {
                                let mut symbols = doc_symbols
                                    .symbols
                                    .values()
                                    .flatten()
                                    .collect::<FxHashSet<_>>()
                                    .into_iter()
                                    .cloned()
                                    .collect::<Vec<_>>();
                                symbols.sort_by(|a, b| a.range.start.cmp(&b.range.start, &snapshot));
                                symbols
                            }
                        })
                        .map_err(Arc::new)
                }
            })
            .shared();

        doc_symbols_data.symbols_update = Some(RunningFetch {
            id: fetch_id,
            version: version_queried_for,
            servers: queried_servers,
            task: new_task.clone(),
        });

        cx.background_spawn(async move {
            match new_task.await {
                Ok(symbols) => symbols,
                Err(error) => {
                    log::error!("{error:#}");
                    Vec::default()
                }
            }
        })
    }

    #[allow(clippy::type_complexity)]
    fn fetch_document_symbols_for_buffer(
        &self,
        buffer: &Entity<Buffer>,
        for_servers: Option<&FxHashSet<LanguageServerId>>,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<Option<FxHashMap<LanguageServerId, Vec<DocumentSymbol>>>>> {
        let symbols_task = self.request_filtered_lsp_locally(buffer, &GetDocumentSymbols, for_servers, cx);
        cx.background_spawn(async move { Ok(Some(symbols_task.await.into_iter().collect())) })
    }
}

#[allow(clippy::single_range_in_vec_init)]
fn flatten_document_symbols(
    symbols: &[DocumentSymbol],
    snapshot: &BufferSnapshot,
    depth: usize,
    output: &mut Vec<OutlineItem<Anchor>>,
) {
    for symbol in symbols {
        let name = super::collapse_newlines(&symbol.name, " ");

        let start = snapshot.clip_point_utf16(symbol.range.start, Bias::Right);
        let end = snapshot.clip_point_utf16(symbol.range.end, Bias::Left);
        let selection_start = snapshot.clip_point_utf16(symbol.selection_range.start, Bias::Right);
        let selection_end = snapshot.clip_point_utf16(symbol.selection_range.end, Bias::Left);

        let range = snapshot.anchor_after(start)..snapshot.anchor_before(end);
        let selection_range = snapshot.anchor_after(selection_start)..snapshot.anchor_before(selection_end);

        let (text, name_ranges, source_range_for_text) =
            enriched_symbol_text(&name, start, selection_start, selection_end, snapshot).unwrap_or_else(|| {
                let name_len = name.len();
                (name.clone(), vec![0..name_len], selection_range.clone())
            });

        output.push(OutlineItem {
            depth,
            range,
            selection_range,
            source_range_for_text,
            text: text.into(),
            highlight_ranges: Vec::new(),
            name_ranges,
            body_range: None,
            annotation_range: None,
        });

        if !symbol.children.is_empty() {
            flatten_document_symbols(&symbol.children, snapshot, depth + 1, output);
        }
    }
}

/// E.g. "struct Foo" instead of "Foo"; same-line prefix only, to avoid pulling in attributes.
#[allow(clippy::single_range_in_vec_init)]
fn enriched_symbol_text(
    name: &str,
    range_start: PointUtf16,
    selection_start: PointUtf16,
    selection_end: PointUtf16,
    snapshot: &BufferSnapshot,
) -> Option<(String, Vec<Range<usize>>, Range<Anchor>)> {
    let text_start =
        if range_start.row == selection_start.row { range_start } else { PointUtf16::new(selection_start.row, 0) };

    let start_offset = snapshot.point_utf16_to_offset(text_start);
    let end_offset = snapshot.point_utf16_to_offset(selection_end);
    if start_offset >= end_offset {
        return None;
    }

    let raw: String = snapshot.text_for_range(start_offset..end_offset).collect();
    let trimmed = raw.trim_start();
    if trimmed.len() <= name.len() || !trimmed.ends_with(name) {
        return None;
    }

    let name_start = trimmed.len() - name.len();
    let leading_ws = raw.len() - trimmed.len();
    let adjusted_start = start_offset + leading_ws;

    Some((
        trimmed.to_owned(),
        vec![name_start..trimmed.len()],
        snapshot.anchor_after(adjusted_start)..snapshot.anchor_before(end_offset),
    ))
}
