use futures::future::join_all;
use gpui::Context;
use gpui::Entity;
use gpui::Task;
use language::Buffer;
use language::BufferSnapshot;
use lsp::LanguageServerId;
use project::lsp_store::BufferDocumentLinks;
use project::lsp_store::LspDocumentLink;
use project::lsp_store::ResolvedDocumentLink;
use rustc_hash::FxHashMap;
use text::BufferId;

use crate::Editor;
use crate::LSP_REQUEST_DEBOUNCE_TIMEOUT;
use crate::LspDataKind;

#[derive(Default)]
pub(super) struct LspDocumentLinks {
    pub(super) per_buffer: FxHashMap<BufferId, BufferDocumentLinks>,
}

impl Editor {
    pub(super) fn refresh_document_links(&mut self, for_buffer: Option<BufferId>, cx: &mut Context<Self>) {
        if !self.lsp_data_enabled() {
            return;
        }
        let Some(project) = self.project.as_ref().map(Entity::downgrade) else {
            return;
        };

        let buffers_to_query = self.lsp_data_buffers(for_buffer, cx);
        self.spawn_lsp_data_tasks(LspDataKind::DocumentLinks, for_buffer, buffers_to_query, cx, |buffer, cx| {
            let project = project.clone();
            let buffer_id = buffer.read(cx).buffer_id();
            cx.spawn(async move |editor, cx| {
                cx.background_executor().timer(LSP_REQUEST_DEBOUNCE_TIMEOUT).await;

                let Ok(task) = project.update(cx, |project, cx| {
                    project.lsp_store().update(cx, |lsp_store, cx| lsp_store.fetch_document_links(&buffer, cx))
                }) else {
                    return;
                };
                let Some(links) = task.await else {
                    return;
                };
                editor
                    .update(cx, |editor, _| {
                        if links.is_empty() {
                            editor.lsp_document_links.per_buffer.remove(&buffer_id);
                        } else {
                            editor.lsp_document_links.per_buffer.insert(buffer_id, links);
                        }
                    })
                    .ok();
            })
        });
    }

    /// Resolution is deduplicated by `LspStore`'s shared task per link; the editor mirror is updated after.
    /// `None` when nothing is cached at `position`, so callers spawn nothing.
    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    pub(crate) fn document_links_at(
        &self,
        buffer: Entity<Buffer>,
        position: text::Anchor,
        cx: &mut Context<Self>,
    ) -> Option<Task<Vec<(LanguageServerId, LspDocumentLink)>>> {
        let buffer_id = buffer.read(cx).buffer_id();
        let snapshot = buffer.read(cx).snapshot();
        let matches = self
            .lsp_document_links
            .per_buffer
            .get(&buffer_id)?
            .iter()
            .flat_map(|(server_id, per_server)| {
                per_server.iter().map(move |(link_id, link)| (*server_id, *link_id, link))
            })
            .filter(|(_, _, link)| link_contains(link, &position, &snapshot))
            .map(|(server_id, link_id, link)| (server_id, link_id, link.clone()))
            .collect::<Vec<_>>();
        if matches.is_empty() {
            return None;
        }

        let project = self.project.clone()?;
        let mut resolved_links = Vec::with_capacity(matches.len());
        let mut pending = Vec::new();
        project.update(cx, |project, cx| {
            project.lsp_store().update(cx, |lsp_store, cx| {
                for (server_id, link_id, _link) in matches {
                    match lsp_store.resolved_document_link(&buffer, server_id, link_id, cx) {
                        Some(ResolvedDocumentLink::Resolved(resolved)) => {
                            resolved_links.push((server_id, link_id, resolved));
                        }
                        Some(ResolvedDocumentLink::Resolving(task)) => {
                            pending.push((server_id, task));
                        }
                        None => {
                            // Cache no longer holds the link (likely a version
                            // bump between the mirror snapshot and now); skip.
                        }
                    }
                }
            });
        });

        if pending.is_empty() {
            return Some(Task::ready(
                resolved_links.into_iter().map(|(server_id, _, link)| (server_id, link)).collect(),
            ));
        }

        Some(cx.spawn(async move |editor, cx| {
            let pending_results =
                join_all(pending.into_iter().map(|(server_id, task)| async move {
                    task.await.map(|(link_id, link)| (server_id, link_id, link))
                }))
                .await;
            resolved_links.extend(pending_results.into_iter().flatten());
            editor
                .update(cx, |editor, cx| {
                    if let Some(by_server) = editor.lsp_document_links.per_buffer.get_mut(&buffer_id) {
                        for (server_id, link_id, resolved) in &resolved_links {
                            if let Some(slot) = by_server.get_mut(server_id).and_then(|links| links.get_mut(link_id)) {
                                *slot = resolved.clone();
                            }
                        }
                    }
                    cx.notify();
                })
                .ok();

            resolved_links.into_iter().map(|(server_id, _, link)| (server_id, link)).collect()
        }))
    }
}

fn link_contains(link: &LspDocumentLink, position: &text::Anchor, snapshot: &BufferSnapshot) -> bool {
    link.range.start.cmp(position, snapshot).is_le() && link.range.end.cmp(position, snapshot).is_ge()
}
