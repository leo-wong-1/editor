use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;
use std::vec;

use exception::Exception;
use exception::exception;
use gpui::App;
use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::Context;
use gpui::Entity;
use gpui::Task;
use gpui::WeakEntity;
use gpui::defer;
use language::Buffer;
use lsp::LSP_REQUEST_TIMEOUT;
use lsp::LanguageServer;
use lsp::LanguageServerId;
use lsp_types::CodeActionKind;
use lsp_types::request::CodeActionResolveRequest;
use lsp_types::request::CodeLensResolve;
use lsp_types::request::ExecuteCommand;
use rustc_hash::FxHashSet;
use text::Anchor;

use super::LanguageServerToQuery;
use super::LocalLspStore;
use super::LspStore;
use super::LspStoreEvent;
use super::rust_analyzer_ext::RENAME_COMMAND;
use crate::CodeAction;
use crate::LspAction;
use crate::ProjectTransaction;
use crate::lsp_store::lsp_command::GetCodeActions;
use crate::lsp_store::lsp_command::GetCodeLens;

impl LocalLspStore {
    async fn execute_code_action_kind_locally(
        lsp_store: WeakEntity<LspStore>,
        mut buffers: Vec<Entity<Buffer>>,
        kind: CodeActionKind,
        push_to_history: bool,
        cx: &mut AsyncApp,
    ) -> Result<ProjectTransaction, Exception> {
        // Do not allow multiple concurrent code actions requests for the
        // same buffer.
        lsp_store.update(cx, |this, cx| {
            let this = &mut this.local;
            buffers.retain(|buffer| this.buffers_being_formatted.insert(buffer.read(cx).buffer_id()));
        })?;
        let _cleanup = defer({
            let this = lsp_store.clone();
            let mut cx = cx.clone();
            let buffers = &buffers;
            move || {
                this.update(&mut cx, |this, cx| {
                    let this = &mut this.local;
                    for buffer in buffers {
                        this.buffers_being_formatted.remove(&buffer.read(cx).buffer_id());
                    }
                })
                .ok();
            }
        });
        let mut project_transaction = ProjectTransaction::default();

        for buffer in &buffers {
            let adapters_and_servers = lsp_store.update(cx, |lsp_store, cx| {
                buffer.update(cx, |buffer, cx| {
                    lsp_store
                        .local
                        .language_servers_for_buffer(buffer, cx)
                        .map(|(adapter, lsp)| (Arc::clone(adapter), Arc::clone(lsp)))
                        .collect::<Vec<_>>()
                })
            })?;
            for (_, language_server) in &adapters_and_servers {
                let actions = Self::get_server_code_actions_from_action_kinds(
                    &lsp_store,
                    language_server.server_id(),
                    vec![kind.clone()],
                    buffer,
                    cx,
                )
                .await?;
                Self::execute_code_actions_on_server(
                    &lsp_store,
                    language_server,
                    buffer,
                    actions,
                    push_to_history,
                    &mut project_transaction,
                    cx,
                )
                .await?;
            }
        }
        Ok(project_transaction)
    }

    pub(super) async fn try_resolve_code_action(
        lang_server: &LanguageServer,
        action: &mut CodeAction,
        can_resolve: bool,
        request_timeout: Duration,
    ) -> Result<(), Exception> {
        match &mut action.lsp_action {
            LspAction::Action(lsp_action) => {
                if !action.resolved
                    && can_resolve
                    && lsp_action.data.is_some()
                    && (lsp_action.command.is_none() || lsp_action.edit.is_none())
                {
                    **lsp_action = lang_server
                        .request::<CodeActionResolveRequest>(*lsp_action.clone(), request_timeout)
                        .await
                        .into_response()?;
                }
            }
            LspAction::CodeLens(lens) => {
                if !action.resolved && can_resolve {
                    *lens =
                        lang_server.request::<CodeLensResolve>(lens.clone(), request_timeout).await.into_response()?;
                }
            }
            LspAction::Command(_) => {}
        }

        action.resolved = true;
        Ok::<_, Exception>(())
    }

    pub(super) async fn get_server_code_actions_from_action_kinds(
        lsp_store: &WeakEntity<LspStore>,
        language_server_id: LanguageServerId,
        code_action_kinds: Vec<CodeActionKind>,
        buffer: &Entity<Buffer>,
        cx: &mut AsyncApp,
    ) -> Result<Vec<CodeAction>, Exception> {
        let actions = lsp_store
            .update(cx, move |this, cx| {
                let request = GetCodeActions {
                    range: Anchor::min_max_range_for_buffer(buffer.read(cx).buffer_id()),
                    kinds: Some(code_action_kinds),
                };
                let server = LanguageServerToQuery::Other(language_server_id);
                this.request_lsp(buffer.clone(), server, request, cx)
            })?
            .await?;
        Ok(actions)
    }

    async fn execute_code_actions_on_server(
        lsp_store: &WeakEntity<LspStore>,
        language_server: &Arc<LanguageServer>,
        buffer: &Entity<Buffer>,
        actions: Vec<CodeAction>,
        push_to_history: bool,
        project_transaction: &mut ProjectTransaction,
        cx: &mut AsyncApp,
    ) -> Result<(), Exception> {
        let request_timeout = LSP_REQUEST_TIMEOUT;
        let server_id = language_server.server_id();
        let can_resolve_actions = lsp_store.update(cx, |lsp_store, cx| {
            lsp_store.text_document_capability_matches_for_server(
                buffer,
                server_id,
                "textDocument/codeAction",
                |capabilities| GetCodeActions::can_resolve_actions(capabilities.server_capabilities),
                cx,
            )
        })?;

        for mut action in actions {
            Self::try_resolve_code_action(language_server, &mut action, can_resolve_actions, request_timeout)
                .await
                .map_err(|error| exception!("resolving a formatting code action", source = error))?;

            if let Some(edit) = action.lsp_action.edit() {
                if edit.changes.is_none() && edit.document_changes.is_none() {
                    continue;
                }

                let new = Self::deserialize_workspace_edit(
                    lsp_store.upgrade().ok_or_else(|| exception!("project dropped"))?,
                    edit.clone(),
                    push_to_history,
                    Arc::clone(language_server),
                    cx,
                )
                .await?;
                project_transaction.0.extend(new.0);
            }

            let Some(command) = action.lsp_action.command() else {
                continue;
            };

            let server_capabilities = language_server.capabilities();
            let available_commands = server_capabilities
                .execute_command_provider
                .as_ref()
                .map_or_default(|options| options.commands.as_slice());
            if !available_commands.contains(&command.command) {
                log::warn!(
                    "Cannot execute a command {} not listed in the language server capabilities",
                    command.command
                );
                continue;
            }

            lsp_store.update(cx, |lsp_store, _| {
                lsp_store.local.last_workspace_edits_by_language_server.remove(&language_server.server_id());
            })?;

            language_server
                .request::<ExecuteCommand>(
                    lsp_types::ExecuteCommandParams {
                        command: command.command.clone(),
                        arguments: command.arguments.clone().unwrap_or_default(),
                        ..Default::default()
                    },
                    request_timeout,
                )
                .await
                .into_response()
                .map_err(|error| exception!("execute command", source = error))?;

            lsp_store.update(cx, |this, _| {
                project_transaction.0.extend(
                    this.local
                        .last_workspace_edits_by_language_server
                        .remove(&language_server.server_id())
                        .unwrap_or_default()
                        .0,
                );
            })?;
        }
        Ok(())
    }
}

/// Whether to rename the symbol under the cursor once the action's edit is applied: the server
/// asked for it, or an extract action made up a name and its snippet put the cursor there.
fn renames_after_edit(kind: Option<&str>, command: Option<&str>, edit: &lsp_types::WorkspaceEdit) -> bool {
    use lsp_types::DocumentChangeOperation;
    use lsp_types::DocumentChanges;
    use lsp_types::Edit;

    if command == Some(RENAME_COMMAND) {
        return true;
    }
    if !kind.is_some_and(|kind| kind.starts_with("refactor.extract")) {
        return false;
    }
    let has_snippet =
        |edit: &lsp_types::TextDocumentEdit| edit.edits.iter().any(|edit| matches!(edit, Edit::Snippet(_)));
    match &edit.document_changes {
        Some(DocumentChanges::Edits(edits)) => edits.iter().any(has_snippet),
        Some(DocumentChanges::Operations(operations)) => operations
            .iter()
            .any(|operation| matches!(operation, DocumentChangeOperation::Edit(edit) if has_snippet(edit))),
        None => false,
    }
}

impl LspStore {
    fn can_resolve_lsp_action_for_buffer(&self, buffer: &Entity<Buffer>, action: &CodeAction, cx: &mut App) -> bool {
        match &action.lsp_action {
            LspAction::Action(_) => self.text_document_capability_matches_for_server(
                buffer,
                action.server_id,
                "textDocument/codeAction",
                |capabilities| GetCodeActions::can_resolve_actions(capabilities.server_capabilities),
                cx,
            ),
            LspAction::CodeLens(_) => self.text_document_capability_matches_for_server(
                buffer,
                action.server_id,
                "textDocument/codeLens",
                |capabilities| GetCodeLens::can_resolve_lens(capabilities.server_capabilities),
                cx,
            ),
            LspAction::Command(_) => false,
        }
    }

    pub fn apply_code_action(
        &self,
        buffer_handle: Entity<Buffer>,
        mut action: CodeAction,
        push_to_history: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<ProjectTransaction, Exception>> {
        let can_resolve = self.can_resolve_lsp_action_for_buffer(&buffer_handle, &action, cx);
        let Some((_, lang_server, request_timeout)) = buffer_handle.update(cx, |buffer, cx| {
            let request_timeout = LSP_REQUEST_TIMEOUT;
            self.language_server_for_local_buffer(buffer, action.server_id, cx)
                .map(|(adapter, server)| (Arc::clone(adapter), Arc::clone(server), request_timeout))
        }) else {
            return Task::ready(Ok(ProjectTransaction::default()));
        };

        cx.spawn(async move |this, cx| {
            LocalLspStore::try_resolve_code_action(&lang_server, &mut action, can_resolve, request_timeout)
                .await
                .map_err(|error| exception!("resolving a code action", source = error))?;
            if let Some(edit) = action.lsp_action.edit()
                && (edit.changes.is_some() || edit.document_changes.is_some())
            {
                let transaction = LocalLspStore::deserialize_workspace_edit(
                    this.upgrade().ok_or_else(|| exception!("no app present"))?,
                    edit.clone(),
                    push_to_history,
                    Arc::clone(&lang_server),
                    cx,
                )
                .await?;
                let kind = action.lsp_action.action_kind();
                let command = action.lsp_action.command().map(|command| command.command.as_str());
                if renames_after_edit(kind.as_ref().map(CodeActionKind::as_str), command, edit) {
                    let buffer_id = buffer_handle.read_with(cx, |buffer, _| buffer.buffer_id());
                    this.update(cx, |_, cx| cx.emit(LspStoreEvent::TriggerRename { buffer_id }))?;
                }
                return Ok(transaction);
            }

            let Some(command) = action.lsp_action.command() else {
                return Ok(ProjectTransaction::default());
            };

            let server_capabilities = lang_server.capabilities();
            let available_commands = server_capabilities
                .execute_command_provider
                .as_ref()
                .map_or_default(|options| options.commands.as_slice());

            if !available_commands.contains(&command.command) {
                log::debug!(
                    "Skipping executeCommand for {}, not listed in language server capabilities",
                    command.command
                );
                return Ok(ProjectTransaction::default());
            }

            let request_timeout = LSP_REQUEST_TIMEOUT;

            this.update(cx, |this, _| {
                this.local.last_workspace_edits_by_language_server.remove(&lang_server.server_id());
            })?;

            let _result = lang_server
                .request::<ExecuteCommand>(
                    lsp_types::ExecuteCommandParams {
                        command: command.command.clone(),
                        arguments: command.arguments.clone().unwrap_or_default(),
                        ..lsp_types::ExecuteCommandParams::default()
                    },
                    request_timeout,
                )
                .await
                .into_response()
                .map_err(|error| exception!("execute command", source = error))?;

            this.update(cx, |this, _| {
                this.local.last_workspace_edits_by_language_server.remove(&lang_server.server_id()).unwrap_or_default()
            })
        })
    }

    pub fn execute_lsp_command(
        &self,
        server_id: LanguageServerId,
        command: String,
        arguments: Vec<serde_json::Value>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<serde_json::Value>, Exception>> {
        let Some(server) = self.language_server_for_id(server_id) else {
            return Task::ready(Err(exception!(format!("language server {server_id} not found"))));
        };
        let available_commands =
            server.capabilities().execute_command_provider.as_ref().map_or_default(|options| options.commands.clone());
        if !available_commands.contains(&command) {
            return Task::ready(Err(exception!(format!("command {command} is not advertised by the language server"))));
        }
        let request_timeout = LSP_REQUEST_TIMEOUT;
        cx.background_spawn(async move {
            server
                .request::<ExecuteCommand>(
                    lsp_types::ExecuteCommandParams {
                        command,
                        arguments,
                        ..lsp_types::ExecuteCommandParams::default()
                    },
                    request_timeout,
                )
                .await
                .into_response()
        })
    }

    pub(crate) fn apply_code_action_kind(
        &self,
        buffers: FxHashSet<Entity<Buffer>>,
        kind: CodeActionKind,
        push_to_history: bool,
        cx: &Context<Self>,
    ) -> Task<Result<ProjectTransaction, Exception>> {
        cx.spawn(async move |lsp_store, cx| {
            let buffers = buffers.into_iter().collect::<Vec<_>>();
            let result =
                LocalLspStore::execute_code_action_kind_locally(lsp_store.clone(), buffers, kind, push_to_history, cx)
                    .await;
            lsp_store.update(cx, |lsp_store, _| {
                lsp_store.update_last_formatting_failure(&result);
            })?;
            result
        })
    }

    pub(crate) fn code_actions(
        &self,
        buffer: &Entity<Buffer>,
        range: Range<Anchor>,
        kinds: Option<Vec<CodeActionKind>>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Option<Vec<CodeAction>>, Exception>> {
        let all_actions_task = self.request_multiple_lsp_locally(buffer, &GetCodeActions { range, kinds }, cx);
        cx.background_spawn(async move {
            Ok(Some(all_actions_task.await.into_iter().flat_map(|(_, actions)| actions).collect()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::RENAME_COMMAND;
    use super::renames_after_edit;

    fn edit(fields: &str) -> lsp_types::WorkspaceEdit {
        let range = r#"{"start":{"line":0,"character":0},"end":{"line":0,"character":0}}"#;
        serde_json::from_str(&format!(
            r#"{{"documentChanges":[{{"textDocument":{{"uri":"file:///a.rs","version":1}},"edits":[{{"range":{range},{fields}}}]}}]}}"#
        ))
        .unwrap()
    }

    #[test]
    fn rename_follows_server_request_or_extract_snippet() {
        let plain = edit(r#""newText":"x""#);
        let snippet = edit(r#""newText":"fn $0fun_name()","insertTextFormat":2"#);

        assert!(renames_after_edit(Some("refactor.rewrite"), Some(RENAME_COMMAND), &plain));
        assert!(renames_after_edit(Some("refactor.extract"), None, &snippet));
        assert!(renames_after_edit(Some("refactor.extract.function"), None, &snippet));
        // An extract without a cursor position, or a snippet from another kind of action.
        assert!(!renames_after_edit(Some("refactor.extract"), None, &plain));
        assert!(!renames_after_edit(Some("quickfix"), None, &snippet));
        assert!(!renames_after_edit(None, Some("other.command"), &snippet));
    }
}
