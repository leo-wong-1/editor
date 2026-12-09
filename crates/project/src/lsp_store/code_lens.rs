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
use lsp::LSP_REQUEST_TIMEOUT;
use lsp::LanguageServerId;
use lsp_types::request::CodeLensResolve;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;

use crate::CodeAction;
use crate::LspAction;
use crate::LspStore;
use crate::LspStoreEvent;
use crate::lsp_store::RunningFetch;
use crate::lsp_store::lsp_command::GetCodeLens;
use crate::lsp_store::missing_servers_to_query;
use crate::lsp_store::next_lsp_fetch_id;

/// `CodeLens.data` is server-private, so this id disambiguates sibling lenses sharing a range on resolve
/// (e.g. TS references + implementations); issued in fetch order, so sorting by it gives server order.
#[derive(Copy, Clone, Hash, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct CodeLensActionId(u64);

pub(crate) type CodeLensActions = FxHashMap<CodeLensActionId, CodeAction>;

type CodeLensTask = Shared<Task<Result<Option<CodeLensActions>, Arc<Exception>>>>;

pub(crate) type CodeLensResolveTask = Shared<Task<Option<(CodeLensActionId, CodeAction)>>>;

#[derive(Debug, Default)]
pub(super) struct CodeLensData {
    lens: FxHashMap<LanguageServerId, CodeLensActions>,
    fetched_servers: FxHashSet<LanguageServerId>,
    next_id: u64,
    update: Option<RunningFetch<CodeLensTask>>,
    resolving: FxHashMap<(LanguageServerId, CodeLensActionId), CodeLensResolveTask>,
}

impl CodeLensData {
    pub(super) fn remove_server_data(&mut self, server_id: LanguageServerId) {
        self.lens.remove(&server_id);
        self.fetched_servers.remove(&server_id);
        self.resolving.retain(|(s, _), _| *s != server_id);
        RunningFetch::discard_if_queried(&mut self.update, server_id);
    }

    fn evict(&mut self, for_server: Option<LanguageServerId>) {
        if let Some(server_id) = for_server {
            self.remove_server_data(server_id);
        } else {
            self.lens.clear();
            self.fetched_servers.clear();
            self.resolving.clear();
            self.update = None;
        }
    }
}

fn flatten_cache(lens: &FxHashMap<LanguageServerId, CodeLensActions>) -> CodeLensActions {
    let mut out = CodeLensActions::default();
    out.reserve(lens.values().map(std::collections::HashMap::len).sum());
    for per_server in lens.values() {
        for (id, action) in per_server {
            out.insert(*id, action.clone());
        }
    }
    out
}

impl LspStore {
    pub(super) fn refresh_code_lens(&mut self, for_server: Option<LanguageServerId>, cx: &mut Context<Self>) {
        for lsp_data in self.lsp_data.values_mut() {
            if let Some(code_lens) = &mut lsp_data.code_lens {
                code_lens.evict(for_server);
            }
        }

        cx.emit(LspStoreEvent::RefreshCodeLens { server_id: for_server });
    }

    /// Resolution is the caller's job, via [`Self::resolve_code_lens`] with the returned ids.
    pub fn code_lens_actions(
        &mut self,
        buffer: &Entity<Buffer>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<CodeLensActions>, Exception>> {
        let buffer_id = buffer.read(cx).buffer_id();
        let fetch_task = self.fetch_code_lenses(buffer, cx);

        cx.spawn(async move |lsp_store, cx| {
            fetch_task.await.map_err(|e| exception!("code lens fetch failed", source = Arc::unwrap_or_clone(e)))?;

            let actions = lsp_store.read_with(cx, |lsp_store, _| {
                lsp_store
                    .lsp_data
                    .get(&buffer_id)
                    .and_then(|data| data.code_lens.as_ref())
                    .map(|code_lens| flatten_cache(&code_lens.lens))
            })?;
            Ok(actions)
        })
    }

    fn fetch_code_lenses(&mut self, buffer: &Entity<Buffer>, cx: &mut Context<Self>) -> CodeLensTask {
        let version_queried_for = buffer.read(cx).version();
        let buffer_id = buffer.read(cx).buffer_id();
        let current_servers = self.language_server_ids_for_request(buffer, &GetCodeLens, cx);

        let mut servers_to_query = None;
        if let Some(lsp_data) = self.current_lsp_data(buffer_id)
            && let Some(cached_lens) = &mut lsp_data.code_lens
        {
            if !version_queried_for.changed_since(&lsp_data.buffer_version) {
                match missing_servers_to_query(
                    &mut cached_lens.lens,
                    &mut cached_lens.fetched_servers,
                    &current_servers,
                ) {
                    Some(missing_servers) => servers_to_query = Some(missing_servers),
                    None => {
                        return Task::ready(Ok(Some(flatten_cache(&cached_lens.lens)))).shared();
                    }
                }
            }
            if let Some(running) = cached_lens.update.as_ref()
                && !version_queried_for.changed_since(&running.version)
                && servers_to_query.as_ref().is_none_or(|missing| missing.is_subset(&running.servers))
            {
                return running.task.clone();
            }
        }

        let lens_lsp_data = self.latest_lsp_data(buffer, cx).code_lens.get_or_insert_default();
        let fetch_id = next_lsp_fetch_id();
        let queried_servers = servers_to_query.clone().unwrap_or_else(|| current_servers.clone());
        let buffer = buffer.clone();
        let query_version_queried_for = version_queried_for.clone();
        let new_task = cx
            .spawn({
                let queried_servers = queried_servers.clone();
                async move |lsp_store, cx| {
                    cx.background_executor().timer(Duration::from_millis(30)).await;
                    let fetched_lens = lsp_store
                        .update(cx, |lsp_store, cx| {
                            lsp_store.fetch_code_lens_for_buffer(&buffer, servers_to_query.as_ref(), cx)
                        })
                        .map_err(Arc::new)?
                        .await
                        .map_err(|error| exception!("fetching code lens", source = error))
                        .map_err(Arc::new);
                    let fetched_lens = match fetched_lens {
                        Ok(fetched_lens) => fetched_lens,
                        Err(e) => {
                            lsp_store
                                .update(cx, |lsp_store, _| {
                                    if let Some(lens_lsp_data) = lsp_store
                                        .lsp_data
                                        .get_mut(&buffer_id)
                                        .and_then(|lsp_data| lsp_data.code_lens.as_mut())
                                    {
                                        RunningFetch::take_finished(&mut lens_lsp_data.update, fetch_id);
                                    }
                                })
                                .ok();
                            return Err(e);
                        }
                    };

                    lsp_store
                        .update(cx, |lsp_store, _| {
                            let lsp_data = lsp_store.current_lsp_data(buffer_id)?;
                            let code_lens = lsp_data.code_lens.as_mut()?;
                            if !RunningFetch::take_finished(&mut code_lens.update, fetch_id) {
                                return Some(flatten_cache(&code_lens.lens));
                            }
                            if let Some(fetched_lens) = fetched_lens {
                                let mut tagged: FxHashMap<LanguageServerId, CodeLensActions> = FxHashMap::default();
                                for (server_id, actions) in fetched_lens {
                                    let mut cache = CodeLensActions::default();
                                    cache.reserve(actions.len());
                                    for action in actions {
                                        let id = CodeLensActionId(code_lens.next_id);
                                        code_lens.next_id += 1;
                                        cache.insert(id, action);
                                    }
                                    tagged.insert(server_id, cache);
                                }
                                if lsp_data.buffer_version == query_version_queried_for {
                                    code_lens.lens.extend(tagged);
                                    code_lens.fetched_servers.extend(queried_servers);
                                } else if !lsp_data.buffer_version.changed_since(&query_version_queried_for) {
                                    lsp_data.buffer_version = query_version_queried_for;
                                    code_lens.lens = tagged;
                                    code_lens.fetched_servers = queried_servers;
                                }
                            }
                            Some(flatten_cache(&code_lens.lens))
                        })
                        .map_err(Arc::new)
                }
            })
            .shared();
        lens_lsp_data.update = Some(RunningFetch {
            id: fetch_id,
            version: version_queried_for,
            servers: queried_servers,
            task: new_task.clone(),
        });
        new_task
    }

    #[allow(clippy::type_complexity)]
    fn fetch_code_lens_for_buffer(
        &self,
        buffer: &Entity<Buffer>,
        for_servers: Option<&FxHashSet<LanguageServerId>>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<FxHashMap<LanguageServerId, Vec<CodeAction>>>, Exception>> {
        let code_lens_actions_task = self.request_filtered_lsp_locally(buffer, &GetCodeLens, for_servers, cx);
        cx.background_spawn(async move { Ok(Some(code_lens_actions_task.await.into_iter().collect())) })
    }

    /// The task is shared per `(server, lens_id)` so concurrent callers drive one request; `None` when the
    /// lens can't be resolved. Visibility and batching policy live in the caller.
    pub fn resolve_code_lens(
        &mut self,
        buffer: &Entity<Buffer>,
        server_id: LanguageServerId,
        lens_id: CodeLensActionId,
        cx: &mut Context<Self>,
    ) -> CodeLensResolveTask {
        let buffer_id = buffer.read(cx).buffer_id();

        let Some(code_lens) = self.lsp_data.get_mut(&buffer_id).and_then(|data| data.code_lens.as_mut()) else {
            return Task::ready(None).shared();
        };
        let key = (server_id, lens_id);
        if let Some(existing) = code_lens.resolving.get(&key) {
            return existing.clone();
        }
        let Some(cached) = code_lens.lens.get(&server_id).and_then(|cache| cache.get(&lens_id)) else {
            return Task::ready(None).shared();
        };
        if cached.resolved {
            return Task::ready(Some((lens_id, cached.clone()))).shared();
        }
        let LspAction::CodeLens(lens) = &cached.lsp_action else {
            return Task::ready(None).shared();
        };
        let lens = lens.clone();

        if !self.text_document_capability_matches_for_server(
            buffer,
            server_id,
            "textDocument/codeLens",
            |capabilities| GetCodeLens::can_resolve_lens(capabilities.server_capabilities),
            cx,
        ) {
            return Task::ready(None).shared();
        }

        let Some(server) = self.language_server_for_id(server_id) else {
            return Task::ready(None).shared();
        };
        let request_timeout = LSP_REQUEST_TIMEOUT;

        let task = cx
            .spawn({
                async move |lsp_store, cx| {
                    let response = server.request::<CodeLensResolve>(lens, request_timeout).await.into_response();
                    lsp_store
                        .update(cx, |lsp_store, _| {
                            let code_lens =
                                lsp_store.lsp_data.get_mut(&buffer_id).and_then(|data| data.code_lens.as_mut())?;
                            code_lens.resolving.remove(&key);
                            let resolved_lens = match response {
                                Ok(resolved_lens) => resolved_lens,
                                Err(e) => {
                                    log::warn!("Failed to resolve code lens: {e:#}");
                                    return None;
                                }
                            };
                            let action =
                                code_lens.lens.get_mut(&server_id).and_then(|cache| cache.get_mut(&lens_id))?;
                            action.resolved = true;
                            action.lsp_action = LspAction::CodeLens(resolved_lens);
                            Some((lens_id, action.clone()))
                        })
                        .ok()
                        .flatten()
                }
            })
            .shared();

        if let Some(code_lens) = self.lsp_data.get_mut(&buffer_id).and_then(|data| data.code_lens.as_mut()) {
            code_lens.resolving.insert(key, task.clone());
        }
        task
    }
}
