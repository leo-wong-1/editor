use std::ops::Range;
use std::sync::Arc;
use std::vec;

use anyhow::Context as _;
use anyhow::Result;
use anyhow::anyhow;
use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::Context;
use gpui::Entity;
use gpui::Task;
use gpui::WeakEntity;
use language::Buffer;
use language::CachedLspAdapter;
use language::range_from_lsp;
use lsp::LanguageServer;
use lsp::LanguageServerId;
use lsp_types::Edit;
use lsp_types::TextEdit;
use rope::PointUtf16;
use rope::Unclipped;
use snippet::Snippet;
use sum_tree::Bias;
use text::Anchor;
use text::LineEnding;
use text::ToOffset as _;
use text::Transaction;

use super::LocalLspStore;
use super::LspStore;
use super::LspStoreEvent;
use crate::ProjectTransaction;

/// Where each replacement's new text starts once all are applied. `edits` are sorted, disjoint
/// ranges with the length of their new text.
fn starts_after_edits(edits: impl IntoIterator<Item = (Range<usize>, usize)>) -> Vec<usize> {
    let mut delta = 0_isize;
    edits
        .into_iter()
        .map(|(range, new_len)| {
            let start = range.start.cast_signed() + delta;
            delta += new_len.cast_signed() - (range.end - range.start).cast_signed();
            start.cast_unsigned()
        })
        .collect()
}

impl LocalLspStore {
    pub(crate) async fn deserialize_text_edits(
        this: Entity<LspStore>,
        buffer_to_edit: Entity<Buffer>,
        edits: Vec<TextEdit>,
        push_to_history: bool,
        _: Arc<CachedLspAdapter>,
        language_server: Arc<LanguageServer>,
        cx: &mut AsyncApp,
    ) -> Result<Option<Transaction>> {
        let edits = this
            .update(cx, |this, cx| {
                this.local.edits_from_lsp(&buffer_to_edit, edits, language_server.server_id(), None, cx)
            })
            .await?;

        let transaction = buffer_to_edit.update(cx, |buffer, cx| {
            buffer.finalize_last_transaction();
            buffer.start_transaction();
            for (range, text) in edits {
                buffer.edit([(range, text)], None, cx);
            }

            buffer.end_transaction(cx).is_some().then(|| {
                let transaction = buffer.finalize_last_transaction().expect("transaction was just ended").clone();
                if !push_to_history {
                    buffer.forget_transaction(transaction.id);
                }
                transaction
            })
        });

        Ok(transaction)
    }

    #[allow(clippy::type_complexity)]
    pub(crate) fn edits_from_lsp(
        &mut self,
        buffer: &Entity<Buffer>,
        lsp_edits: impl 'static + Send + IntoIterator<Item = TextEdit>,
        server_id: LanguageServerId,
        version: Option<i32>,
        cx: &Context<LspStore>,
    ) -> Task<Result<Vec<(Range<Anchor>, Arc<str>)>>> {
        let snapshot = self.buffer_snapshot_for_lsp_version(buffer, server_id, version, cx);
        cx.background_spawn(async move {
            let snapshot = snapshot?;
            let mut lsp_edits = lsp_edits
                .into_iter()
                .map(|mut edit| {
                    LineEnding::normalize(&mut edit.new_text);
                    (range_from_lsp(edit.range), edit.new_text)
                })
                .collect::<Vec<_>>();

            lsp_edits.sort_by_key(|(range, _)| (range.start, range.end));

            let mut lsp_edits = lsp_edits.into_iter().peekable();
            let mut edits = Vec::new();
            while let Some((range, mut new_text)) = lsp_edits.next() {
                // Clip invalid ranges provided by the language server.
                let mut range = snapshot.clip_point_utf16(range.start, Bias::Left)
                    ..snapshot.clip_point_utf16(range.end, Bias::Left);

                // Merge adjacent edits and ones separated only by a newline (rust-analyzer rewrites whole buffers
                // that way), so edits that cancel out are combined before the diff below.
                while let Some((next_range, next_text)) = lsp_edits.peek() {
                    if next_range.start.0 > range.end {
                        if next_range.start.0.row > range.end.row + 1
                            || next_range.start.0.column > 0
                            || snapshot
                                .clip_point_utf16(Unclipped(PointUtf16::new(range.end.row, u32::MAX)), Bias::Left)
                                > range.end
                        {
                            break;
                        }
                        new_text.push('\n');
                    }
                    range.end = snapshot.clip_point_utf16(next_range.end, Bias::Left);
                    new_text.push_str(next_text);
                    lsp_edits.next();
                }

                // Diff multiline edits so anchors in unchanged regions keep their positions.
                if range.end.row > range.start.row {
                    let offset = range.start.to_offset(&snapshot);
                    let old_text = snapshot.text_for_range(range).collect::<String>();
                    let range_edits = language::text_diff(old_text.as_str(), &new_text);
                    edits.extend(range_edits.into_iter().map(|(range, replacement)| {
                        (
                            snapshot.anchor_after(offset + range.start)..snapshot.anchor_before(offset + range.end),
                            replacement,
                        )
                    }));
                } else if range.end == range.start {
                    let anchor = snapshot.anchor_after(range.start);
                    edits.push((anchor..anchor, new_text.into()));
                } else {
                    let edit_start = snapshot.anchor_after(range.start);
                    let edit_end = snapshot.anchor_before(range.end);
                    edits.push((edit_start..edit_end, new_text.into()));
                }
            }

            Ok(edits)
        })
    }

    pub(crate) async fn deserialize_workspace_edit(
        this: Entity<LspStore>,
        edit: lsp_types::WorkspaceEdit,
        push_to_history: bool,
        language_server: Arc<LanguageServer>,
        cx: &mut AsyncApp,
    ) -> Result<ProjectTransaction> {
        let fs = this.read_with(cx, |this, _| Arc::clone(&this.local.fs));

        let mut operations = Vec::new();
        if let Some(document_changes) = edit.document_changes {
            match document_changes {
                lsp_types::DocumentChanges::Edits(edits) => {
                    operations.extend(edits.into_iter().map(lsp_types::DocumentChangeOperation::Edit));
                }
                lsp_types::DocumentChanges::Operations(ops) => operations = ops,
            }
        } else if let Some(changes) = edit.changes {
            operations.extend(changes.into_iter().map(|(uri, edits)| {
                lsp_types::DocumentChangeOperation::Edit(lsp_types::TextDocumentEdit {
                    text_document: lsp_types::OptionalVersionedTextDocumentIdentifier { uri, version: None },
                    edits: edits.into_iter().map(Edit::Plain).collect(),
                })
            }));
        }

        let mut project_transaction = ProjectTransaction::default();
        for operation in operations {
            match operation {
                lsp_types::DocumentChangeOperation::Op(lsp_types::ResourceOp::Create(op)) => {
                    let abs_path = op.uri.to_file_path().map_err(|()| anyhow!("can't convert URI to path"))?;

                    if let Some(parent_path) = abs_path.parent() {
                        fs.create_dir(parent_path).await?;
                    }
                    if abs_path.ends_with("/") {
                        fs.create_dir(&abs_path).await?;
                    } else {
                        fs.create_file(
                            &abs_path,
                            op.options.map_or_default(|options| fs::CreateOptions {
                                overwrite: options.overwrite.unwrap_or(false),
                                ignore_if_exists: options.ignore_if_exists.unwrap_or(false),
                            }),
                        )
                        .await?;
                    }
                }

                lsp_types::DocumentChangeOperation::Op(lsp_types::ResourceOp::Rename(op)) => {
                    let source_abs_path =
                        op.old_uri.to_file_path().map_err(|()| anyhow!("can't convert URI to path"))?;
                    let target_abs_path =
                        op.new_uri.to_file_path().map_err(|()| anyhow!("can't convert URI to path"))?;

                    // A rename-symbol file rename edits only the in-memory buffer; save it first or fs.rename moves
                    // stale disk content and the files' contents swap.
                    let dirty_buffer = this.update(cx, |this, cx| {
                        let project_path =
                            this.worktree_store().read(cx).project_path_for_absolute_path(&source_abs_path, cx)?;
                        let buffer = this.buffer_store().read(cx).get_by_path(&project_path)?;
                        buffer.read(cx).is_dirty().then_some(buffer)
                    });
                    if let Some(buffer) = dirty_buffer {
                        this.update(cx, |this, cx| {
                            this.buffer_store().update(cx, |buffer_store, cx| buffer_store.save_buffer(buffer, cx))
                        })
                        .await?;
                    }

                    let options = fs::RenameOptions {
                        overwrite: op.options.as_ref().and_then(|options| options.overwrite).unwrap_or(false),
                        ignore_if_exists: op
                            .options
                            .as_ref()
                            .and_then(|options| options.ignore_if_exists)
                            .unwrap_or(false),
                        create_parents: true,
                    };

                    fs.rename(&source_abs_path, &target_abs_path, options).await?;

                    // Keep the entry id so an open buffer follows to the new path even if the watcher reports deletion
                    // before creation; only possible within one worktree, otherwise the watcher handles it.
                    let refresh = this.update(cx, |this, cx| {
                        let (source_worktree, source_rel_path) =
                            this.worktree_store().read(cx).find_worktree(&source_abs_path, cx)?;
                        let (target_worktree, target_rel_path) =
                            this.worktree_store().read(cx).find_worktree(&target_abs_path, cx)?;
                        if source_worktree != target_worktree {
                            return None;
                        }
                        target_worktree.update(cx, |worktree, cx| {
                            Some(worktree.refresh_entry(target_rel_path, Some(&source_rel_path), cx))
                        })
                    });
                    if let Some(refresh) = refresh {
                        refresh.await?;
                    }
                }

                lsp_types::DocumentChangeOperation::Op(lsp_types::ResourceOp::Delete(op)) => {
                    let abs_path = op.uri.to_file_path().map_err(|()| anyhow!("can't convert URI to path"))?;
                    let options = op.options.map_or_default(|options| fs::RemoveOptions {
                        recursive: options.recursive.unwrap_or(false),
                        ignore_if_not_exists: options.ignore_if_not_exists.unwrap_or(false),
                    });
                    if abs_path.ends_with("/") {
                        fs.remove_dir(&abs_path, options).await?;
                    } else {
                        fs.remove_file(&abs_path, options).await?;
                    }
                }

                lsp_types::DocumentChangeOperation::Edit(op) => {
                    let buffer_to_edit = this
                        .update(cx, |this, cx| {
                            this.open_local_buffer_via_lsp(
                                op.text_document.uri.clone(),
                                language_server.server_id(),
                                cx,
                            )
                        })
                        .await?;

                    let (edits, snippet_edits) = this.update(cx, |this, cx| {
                        let (mut edits, mut snippet_edits) = (vec![], vec![]);
                        for edit in op.edits {
                            match edit {
                                Edit::Plain(edit) => {
                                    if !edits.contains(&edit) {
                                        edits.push(edit);
                                    }
                                }
                                Edit::Annotated(edit) => {
                                    if !edits.contains(&edit.text_edit) {
                                        edits.push(edit.text_edit);
                                    }
                                }
                                Edit::Snippet(edit) => {
                                    if let Ok(snippet) = Snippet::parse(&edit.snippet.value) {
                                        snippet_edits.push((edit.range, snippet));
                                    }
                                }
                            }
                        }
                        let server_id = language_server.server_id();
                        let version = op.text_document.version;
                        // Anchored against the same document version as the plain edits.
                        let snippet_edits = if snippet_edits.is_empty() {
                            Ok(Vec::new())
                        } else {
                            this.local.buffer_snapshot_for_lsp_version(&buffer_to_edit, server_id, version, cx).map(
                                |snapshot| {
                                    snippet_edits
                                        .into_iter()
                                        .map(|(range, snippet)| {
                                            let range = range_from_lsp(range);
                                            let start = snapshot.clip_point_utf16(range.start, Bias::Left);
                                            let end = snapshot.clip_point_utf16(range.end, Bias::Left);
                                            let start_anchor = snapshot.anchor_after(start);
                                            let end_anchor =
                                                if start == end { start_anchor } else { snapshot.anchor_before(end) };
                                            (start_anchor..end_anchor, snippet)
                                        })
                                        .collect::<Vec<_>>()
                                },
                            )
                        };
                        let edits = this.local.edits_from_lsp(&buffer_to_edit, edits, server_id, version, cx);
                        (edits, snippet_edits)
                    });
                    let snippet_edits = snippet_edits?;
                    let edits = edits.await?;

                    let (transaction, snippets) = buffer_to_edit.update(cx, |buffer, cx| {
                        buffer.finalize_last_transaction();
                        buffer.start_transaction();
                        // Snippets go in as plain text, in one undo step with the other edits;
                        // the focused editor then takes their tabstops.
                        let snapshot = buffer.text_snapshot();
                        let mut snippet_edits = snippet_edits
                            .into_iter()
                            .map(|(range, snippet)| {
                                (range.start.to_offset(&snapshot)..range.end.to_offset(&snapshot), snippet)
                            })
                            .collect::<Vec<_>>();
                        snippet_edits.sort_by_key(|(range, _)| range.start);
                        if !snippet_edits.is_empty() {
                            buffer.edit(
                                snippet_edits.iter().map(|(range, snippet)| (range.clone(), snippet.text.as_str())),
                                None,
                                cx,
                            );
                        }
                        let starts = starts_after_edits(
                            snippet_edits.iter().map(|(range, snippet)| (range.clone(), snippet.text.len())),
                        );
                        let snippets = snippet_edits
                            .into_iter()
                            .zip(starts)
                            .map(|((_, snippet), start)| (buffer.anchor_after(start), snippet))
                            .collect::<Vec<_>>();
                        for (range, text) in edits {
                            buffer.edit([(range, text)], None, cx);
                        }

                        let transaction = buffer.end_transaction(cx).and_then(|transaction_id| {
                            if push_to_history {
                                buffer.finalize_last_transaction();
                                buffer.get_transaction(transaction_id).cloned()
                            } else {
                                buffer.forget_transaction(transaction_id)
                            }
                        });
                        (transaction, snippets)
                    });
                    if !snippets.is_empty() {
                        let buffer_id = buffer_to_edit.read_with(cx, |buffer, _| buffer.buffer_id());
                        this.update(cx, |_, cx| cx.emit(LspStoreEvent::SnippetEdit { buffer_id, edits: snippets }));
                    }
                    if let Some(transaction) = transaction {
                        project_transaction.0.insert(buffer_to_edit, transaction);
                    }
                }
            }
        }

        Ok(project_transaction)
    }

    pub(super) async fn on_lsp_workspace_edit(
        this: WeakEntity<LspStore>,
        params: lsp_types::ApplyWorkspaceEditParams,
        server_id: LanguageServerId,
        cx: &mut AsyncApp,
    ) -> Result<lsp_types::ApplyWorkspaceEditResponse> {
        let this = this.upgrade().context("project project closed")?;
        let language_server = this
            .read_with(cx, |this, _| this.language_server_for_id(server_id))
            .context("language server not found")?;
        let transaction =
            match Self::deserialize_workspace_edit(this.clone(), params.edit, true, Arc::clone(&language_server), cx)
                .await
            {
                Ok(transaction) => Some(transaction),
                Err(error) => {
                    log::error!("{error:#}");
                    None
                }
            };
        this.update(cx, |this, cx| {
            if let Some(transaction) = transaction {
                cx.emit(LspStoreEvent::WorkspaceEditApplied(transaction.clone()));

                this.local.last_workspace_edits_by_language_server.insert(server_id, transaction);
            }
        });
        Ok(lsp_types::ApplyWorkspaceEditResponse { applied: true, failed_change: None, failure_reason: None })
    }
}

#[cfg(test)]
mod tests {
    use super::starts_after_edits;

    #[test]
    fn starts_after_edits_shifts_by_earlier_edits() {
        // An insertion, a shrinking replacement and a growing one.
        assert_eq!(starts_after_edits([(2..2, 5), (10..14, 1), (20..21, 3)]), [2, 15, 22]);
        assert_eq!(starts_after_edits([]), Vec::<usize>::new());
    }
}
