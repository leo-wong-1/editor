use std::str::FromStr as _;
use std::sync::Arc;
use std::time::Duration;

use exception::Exception;
use exception::exception;
use futures::FutureExt as _;
use futures::future::Shared;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::Task;
use language::Buffer;
use language::point_to_lsp;
use lsp::LSP_REQUEST_TIMEOUT;
use lsp::LanguageServerId;
use lsp_types::request::DocumentLinkResolve;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use text::BufferId;
use text::ToPointUtf16 as _;

use crate::lsp_store::LspStore;
use crate::lsp_store::LspStoreEvent;
use crate::lsp_store::RunningFetch;
use crate::lsp_store::lsp_command::GetDocumentLinks;
use crate::lsp_store::lsp_command::LspDocumentLink;
use crate::lsp_store::missing_servers_to_query;
use crate::lsp_store::next_lsp_fetch_id;

#[derive(Copy, Clone, Hash, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct DocumentLinkId(u64);

pub type BufferDocumentLinks = FxHashMap<LanguageServerId, FxHashMap<DocumentLinkId, LspDocumentLink>>;

type DocumentLinksTask = Shared<Task<Result<Option<BufferDocumentLinks>, Arc<Exception>>>>;

pub(super) type DocumentLinkResolveTask = Shared<Task<Option<(DocumentLinkId, LspDocumentLink)>>>;

#[derive(Debug, Default)]
pub(super) struct DocumentLinksData {
    links: BufferDocumentLinks,
    fetched_servers: FxHashSet<LanguageServerId>,
    next_id: u64,
    links_update: Option<RunningFetch<DocumentLinksTask>>,
    link_resolves: FxHashMap<(LanguageServerId, DocumentLinkId), DocumentLinkResolveTask>,
}

impl DocumentLinksData {
    pub(super) fn remove_server_data(&mut self, server_id: LanguageServerId) {
        self.links.remove(&server_id);
        self.fetched_servers.remove(&server_id);
        self.link_resolves.retain(|(resolved_server, _), _| *resolved_server != server_id);
        RunningFetch::discard_if_queried(&mut self.links_update, server_id);
    }

    fn evict(&mut self, for_server: Option<LanguageServerId>) {
        if let Some(server_id) = for_server {
            self.remove_server_data(server_id);
        } else {
            self.links.clear();
            self.fetched_servers.clear();
            self.link_resolves.clear();
            self.links_update = None;
        }
    }
}

/// Resolved, an in-flight `Shared` task deduplicated across editors, or `None` when the cache lost the link.
pub enum ResolvedDocumentLink {
    Resolved(LspDocumentLink),
    Resolving(DocumentLinkResolveTask),
}

impl LspStore {
    pub(super) fn refresh_document_links(&mut self, for_server: Option<LanguageServerId>, cx: &mut Context<Self>) {
        for lsp_data in self.lsp_data.values_mut() {
            if let Some(document_links) = &mut lsp_data.document_links {
                document_links.evict(for_server);
            }
        }

        cx.emit(LspStoreEvent::RefreshDocumentLinks { server_id: for_server });
    }

    /// `None` means skipped or failed; the caller should keep its previous data.
    pub fn fetch_document_links(
        &mut self,
        buffer: &Entity<Buffer>,
        cx: &mut Context<Self>,
    ) -> Task<Option<BufferDocumentLinks>> {
        let version_queried_for = buffer.read(cx).version();
        let buffer_id = buffer.read(cx).buffer_id();

        let current_servers = self.language_server_ids_for_request(buffer, &GetDocumentLinks, cx);

        let mut servers_to_query = None;
        if let Some(lsp_data) = self.current_lsp_data(buffer_id) {
            if !version_queried_for.changed_since(&lsp_data.buffer_version)
                && let Some(cached) = &mut lsp_data.document_links
            {
                match missing_servers_to_query(&mut cached.links, &mut cached.fetched_servers, &current_servers) {
                    Some(missing_servers) => servers_to_query = Some(missing_servers),
                    None => return Task::ready(Some(cached.links.clone())),
                }
            }
            if let Some(document_links) = &lsp_data.document_links
                && let Some(running) = &document_links.links_update
                && !version_queried_for.changed_since(&running.version)
                && servers_to_query.as_ref().is_none_or(|missing| missing.is_subset(&running.servers))
            {
                let running = running.task.clone();
                return cx.background_spawn(async move { running.await.ok().flatten() });
            }
        }

        let links_lsp_data = self.latest_lsp_data(buffer, cx).document_links.get_or_insert_default();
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
                            lsp_store.fetch_document_links_for_buffer(&buffer, servers_to_query.as_ref(), cx)
                        })
                        .map_err(Arc::new)?
                        .await
                        .map_err(|error| exception!("fetching document links", source = error))
                        .map_err(Arc::new);

                    let fetched = match fetched {
                        Ok(fetched) => fetched,
                        Err(e) => {
                            lsp_store
                                .update(cx, |lsp_store, _| {
                                    if let Some(lsp_data) = lsp_store.lsp_data.get_mut(&buffer_id)
                                        && let Some(document_links) = &mut lsp_data.document_links
                                    {
                                        RunningFetch::take_finished(&mut document_links.links_update, fetch_id);
                                    }
                                })
                                .ok();
                            return Err(e);
                        }
                    };

                    lsp_store
                        .update(cx, |lsp_store, cx| {
                            let lsp_data = lsp_store.latest_lsp_data(&buffer, cx);
                            let links_data = lsp_data.document_links.get_or_insert_default();
                            if !RunningFetch::take_finished(&mut links_data.links_update, fetch_id) {
                                return Some(links_data.links.clone());
                            }

                            let fetched_links = fetched?;

                            let mut tagged = BufferDocumentLinks::default();
                            for (server_id, server_links) in fetched_links {
                                let mut by_id = FxHashMap::default();
                                by_id.reserve(server_links.len());
                                for link in server_links {
                                    let id = DocumentLinkId(links_data.next_id);
                                    links_data.next_id += 1;
                                    by_id.insert(id, link);
                                }
                                tagged.insert(server_id, by_id);
                            }

                            if lsp_data.buffer_version == query_version {
                                for (server_id, new_links) in &tagged {
                                    links_data.links.insert(*server_id, new_links.clone());
                                }
                                links_data.fetched_servers.extend(queried_servers);
                                // New links are unresolved, so drop resolves keyed to the prior ids.
                                links_data.link_resolves.clear();
                                Some(links_data.links.clone())
                            } else if !lsp_data.buffer_version.changed_since(&query_version) {
                                lsp_data.buffer_version = query_version;
                                links_data.links = tagged;
                                links_data.fetched_servers = queried_servers;
                                links_data.link_resolves.clear();
                                Some(links_data.links.clone())
                            } else {
                                None
                            }
                        })
                        .map_err(Arc::new)
                }
            })
            .shared();

        links_lsp_data.links_update = Some(RunningFetch {
            id: fetch_id,
            version: version_queried_for,
            servers: queried_servers,
            task: new_task.clone(),
        });

        cx.background_spawn(async move { new_task.await.ok().flatten() })
    }

    #[allow(clippy::type_complexity)]
    fn fetch_document_links_for_buffer(
        &self,
        buffer: &Entity<Buffer>,
        for_servers: Option<&FxHashSet<LanguageServerId>>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<FxHashMap<LanguageServerId, Vec<LspDocumentLink>>>, Exception>> {
        let links_task = self.request_filtered_lsp_locally(buffer, &GetDocumentLinks, for_servers, cx);
        cx.background_spawn(async move { Ok(Some(links_task.await.into_iter().collect())) })
    }

    /// Dedupes in-flight resolves across editors via a `Shared` task; `None` when the cache no longer
    /// holds the link (likely a version bump).
    pub fn resolved_document_link(
        &mut self,
        buffer: &Entity<Buffer>,
        server_id: LanguageServerId,
        link_id: DocumentLinkId,
        cx: &mut Context<Self>,
    ) -> Option<ResolvedDocumentLink> {
        let buffer_id = buffer.read(cx).buffer_id();

        let document_links = self.lsp_data.get(&buffer_id)?.document_links.as_ref()?;
        let cached_link = document_links.links.get(&server_id)?.get(&link_id)?.clone();

        if cached_link.resolved {
            return Some(ResolvedDocumentLink::Resolved(cached_link));
        }

        let key = (server_id, link_id);
        if let Some(running) = document_links.link_resolves.get(&key) {
            return Some(ResolvedDocumentLink::Resolving(running.clone()));
        }

        let resolve_task = self.resolve_document_link_request(buffer, server_id, &cached_link, cx);
        let query_version = self.lsp_data.get(&buffer_id)?.buffer_version.clone();
        let resolve_task = cx
            .spawn(async move |lsp_store, cx| {
                let resolved = resolve_task.await;
                lsp_store
                    .update(cx, |lsp_store, _| {
                        let lsp_data = lsp_store.lsp_data.get_mut(&buffer_id)?;
                        if lsp_data.buffer_version != query_version {
                            return None;
                        }
                        let links_data = lsp_data.document_links.as_mut()?;
                        links_data.link_resolves.remove(&key);
                        let updated = if let Some(resolved) = resolved {
                            lsp_store.cache_resolved_link(buffer_id, server_id, link_id, &resolved)?
                        } else {
                            // No resolution possible: mark resolved so hovers don't retry, and yield the entry as-is.
                            let links_data = lsp_data.document_links.as_mut()?;
                            let link = links_data.links.get_mut(&server_id)?.get_mut(&link_id)?;
                            link.resolved = true;
                            link.clone()
                        };
                        Some((link_id, updated))
                    })
                    .ok()
                    .flatten()
            })
            .shared();

        let document_links = self.lsp_data.get_mut(&buffer_id)?.document_links.as_mut()?;
        document_links.link_resolves.insert(key, resolve_task.clone());
        Some(ResolvedDocumentLink::Resolving(resolve_task))
    }

    /// The task yields `None` without a local server or `resolveProvider`.
    fn resolve_document_link_request(
        &self,
        buffer: &Entity<Buffer>,
        server_id: LanguageServerId,
        cached_link: &LspDocumentLink,
        cx: &mut Context<Self>,
    ) -> Task<Option<lsp_types::DocumentLink>> {
        let snapshot = buffer.read(cx).snapshot();
        let lsp_link = lsp_types::DocumentLink {
            range: lsp_types::Range {
                start: point_to_lsp(cached_link.range.start.to_point_utf16(&snapshot)),
                end: point_to_lsp(cached_link.range.end.to_point_utf16(&snapshot)),
            },
            target: cached_link.target.as_ref().and_then(|s| lsp_types::Uri::from_str(s).ok()),
            tooltip: cached_link.tooltip.as_deref().map(str::to_owned),
            data: cached_link.data.clone(),
        };

        if !self.text_document_capability_matches_for_server(
            buffer,
            server_id,
            "textDocument/documentLink",
            |capabilities| can_resolve_link(capabilities.server_capabilities),
            cx,
        ) {
            return Task::ready(None);
        }

        let Some(server) = self.language_server_for_id(server_id) else {
            return Task::ready(None);
        };
        let request_timeout = LSP_REQUEST_TIMEOUT;
        cx.background_spawn(async move {
            match server.request::<DocumentLinkResolve>(lsp_link, request_timeout).await.into_response() {
                Ok(link) => Some(link),
                Err(error) => {
                    log::error!("{error:#}");
                    None
                }
            }
        })
    }

    fn cache_resolved_link(
        &mut self,
        buffer_id: BufferId,
        server_id: LanguageServerId,
        link_id: DocumentLinkId,
        resolved: &lsp_types::DocumentLink,
    ) -> Option<LspDocumentLink> {
        let document_links = self.lsp_data.get_mut(&buffer_id)?.document_links.as_mut()?;
        let link = document_links.links.get_mut(&server_id)?.get_mut(&link_id)?;
        link.target = resolved.target.as_ref().map(|u| u.to_string().into());
        if let Some(tooltip) = &resolved.tooltip {
            link.tooltip = Some(tooltip.clone().into());
        }
        link.data.clone_from(&resolved.data);
        link.resolved = true;
        Some(link.clone())
    }
}

fn can_resolve_link(capabilities: &lsp_types::ServerCapabilities) -> bool {
    capabilities.document_link_provider.as_ref().and_then(|opts| opts.resolve_provider).unwrap_or(false)
}
