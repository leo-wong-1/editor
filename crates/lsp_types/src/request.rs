use serde::Serialize;
use serde::de::DeserializeOwned;

use super::ApplyWorkspaceEditParams;
use super::ApplyWorkspaceEditResponse;
use super::CodeAction;
use super::CodeActionParams;
use super::CodeActionResponse;
use super::CodeLens;
use super::CodeLensParams;
use super::ColorInformation;
use super::CompletionItem;
use super::CompletionParams;
use super::CompletionResponse;
use super::ConfigurationParams;
use super::Debug;
use super::DocumentColorParams;
use super::DocumentDiagnosticParams;
use super::DocumentDiagnosticReportResult;
use super::DocumentFormattingParams;
use super::DocumentHighlight;
use super::DocumentHighlightParams;
use super::DocumentLink;
use super::DocumentLinkParams;
use super::DocumentOnTypeFormattingParams;
use super::DocumentRangeFormattingParams;
use super::DocumentSymbolParams;
use super::DocumentSymbolResponse;
use super::ExecuteCommandParams;
use super::FoldingRange;
use super::FoldingRangeParams;
use super::GotoDefinitionParams;
use super::GotoDefinitionResponse;
use super::Hover;
use super::HoverParams;
use super::InitializeParams;
use super::InitializeResult;
use super::InlayHint;
use super::InlayHintParams;
use super::LinkedEditingRangeParams;
use super::LinkedEditingRanges;
use super::Location;
use super::MessageActionItem;
use super::PrepareRenameResponse;
use super::ReferenceParams;
use super::RegistrationParams;
use super::RenameFilesParams;
use super::RenameParams;
use super::SemanticTokensDeltaParams;
use super::SemanticTokensFullDeltaResult;
use super::SemanticTokensParams;
use super::SemanticTokensResult;
use super::ShowDocumentParams;
use super::ShowDocumentResult;
use super::ShowMessageRequestParams;
use super::TextDocumentPositionParams;
use super::TextEdit;
use super::UnregistrationParams;
use super::Value;
use super::WorkDoneProgressCreateParams;
use super::WorkspaceDiagnosticParams;
use super::WorkspaceDiagnosticReportResult;
use super::WorkspaceEdit;
use super::WorkspaceFolder;
use super::WorkspaceSymbolParams;
use super::WorkspaceSymbolResponse;

pub trait Request {
    type Params: DeserializeOwned + Serialize + Send + Sync + 'static;
    type Result: DeserializeOwned + Serialize + Send + Sync + 'static;
    const METHOD: &'static str;
}

#[macro_export]
macro_rules! lsp_request {
    ("initialize") => {
        $crate::request::Initialize
    };
    ("shutdown") => {
        $crate::request::Shutdown
    };

    ("window/showMessageRequest") => {
        $crate::request::ShowMessageRequest
    };

    ("client/registerCapability") => {
        $crate::request::RegisterCapability
    };
    ("client/unregisterCapability") => {
        $crate::request::UnregisterCapability
    };

    ("workspace/symbol") => {
        $crate::request::WorkspaceSymbolRequest
    };
    ("workspace/executeCommand") => {
        $crate::request::ExecuteCommand
    };

    ("textDocument/completion") => {
        $crate::request::Completion
    };
    ("completionItem/resolve") => {
        $crate::request::ResolveCompletionItem
    };
    ("textDocument/hover") => {
        $crate::request::HoverRequest
    };
    ("textDocument/declaration") => {
        $crate::request::GotoDeclaration
    };
    ("textDocument/definition") => {
        $crate::request::GotoDefinition
    };
    ("textDocument/references") => {
        $crate::request::References
    };
    ("textDocument/documentHighlight") => {
        $crate::request::DocumentHighlightRequest
    };
    ("textDocument/documentSymbol") => {
        $crate::request::DocumentSymbolRequest
    };
    ("textDocument/codeAction") => {
        $crate::request::CodeActionRequest
    };
    ("textDocument/codeLens") => {
        $crate::request::CodeLensRequest
    };
    ("codeLens/resolve") => {
        $crate::request::CodeLensResolve
    };
    ("textDocument/documentLink") => {
        $crate::request::DocumentLinkRequest
    };
    ("documentLink/resolve") => {
        $crate::request::DocumentLinkResolve
    };
    ("workspace/applyEdit") => {
        $crate::request::ApplyWorkspaceEdit
    };
    ("textDocument/rangeFormatting") => {
        $crate::request::RangeFormatting
    };
    ("textDocument/onTypeFormatting") => {
        $crate::request::OnTypeFormatting
    };
    ("textDocument/formatting") => {
        $crate::request::Formatting
    };
    ("textDocument/rename") => {
        $crate::request::Rename
    };
    ("textDocument/documentColor") => {
        $crate::request::DocumentColor
    };
    ("textDocument/foldingRange") => {
        $crate::request::FoldingRangeRequest
    };
    ("textDocument/prepareRename") => {
        $crate::request::PrepareRenameRequest
    };
    ("textDocument/implementation") => {
        $crate::request::GotoImplementation
    };
    ("textDocument/typeDefinition") => {
        $crate::request::GotoTypeDefinition
    };
    ("workspace/workspaceFolders") => {
        $crate::request::WorkspaceFoldersRequest
    };
    ("workspace/configuration") => {
        $crate::request::WorkspaceConfiguration
    };
    ("window/workDoneProgress/create") => {
        $crate::request::WorkDoneProgressCreate
    };
    ("textDocument/linkedEditingRange") => {
        $crate::request::LinkedEditingRange
    };
    ("textDocument/semanticTokens/full") => {
        $crate::request::SemanticTokensFullRequest
    };
    ("textDocument/semanticTokens/full/delta") => {
        $crate::request::SemanticTokensFullDeltaRequest
    };
    ("textDocument/inlayHint") => {
        $crate::request::InlayHintRequest
    };
    ("textDocument/diagnostic") => {
        $crate::request::DocumentDiagnosticRequest
    };
    ("workspace/diagnostic") => {
        $crate::request::WorkspaceDiagnosticRequest
    };
    ("workspace/diagnostic/refresh") => {
        $crate::request::WorkspaceDiagnosticRefresh
    };
    ("workspace/willRenameFiles") => {
        $crate::request::WillRenameFiles
    };
    ("workspace/semanticTokens/refresh") => {
        $crate::request::SemanticTokensRefresh
    };
    ("workspace/codeLens/refresh") => {
        $crate::request::CodeLensRefresh
    };
    ("workspace/inlayHint/refresh") => {
        $crate::request::InlayHintRefreshRequest
    };
    ("codeAction/resolve") => {
        $crate::request::CodeActionResolveRequest
    };
    ("inlayHint/resolve") => {
        $crate::request::InlayHintResolveRequest
    };
    ("window/showDocument") => {
        $crate::request::ShowDocument
    };
}

/// Must be the first request; earlier requests error with `code: -32001`, earlier notifications are dropped.
#[derive(Debug)]
pub struct Initialize(!);

impl Request for Initialize {
    type Params = InitializeParams;
    type Result = InitializeResult;
    const METHOD: &'static str = "initialize";
}

/// Asks the server to shut down but not exit, so the response can still be delivered.
#[derive(Debug)]
pub struct Shutdown(!);

impl Request for Shutdown {
    type Params = ();
    type Result = ();
    const METHOD: &'static str = "shutdown";
}

/// Unlike the show message notification, it can pass actions and wait for an answer.
#[derive(Debug)]
pub struct ShowMessageRequest(!);

impl Request for ShowMessageRequest {
    type Params = ShowMessageRequestParams;
    type Result = Option<MessageActionItem>;
    const METHOD: &'static str = "window/showMessageRequest";
}

/// Not all clients support dynamic registration; they opt in via `GenericCapability`.
#[derive(Debug)]
pub struct RegisterCapability(!);

impl Request for RegisterCapability {
    type Params = RegistrationParams;
    type Result = ();
    const METHOD: &'static str = "client/registerCapability";
}

/// The client/unregisterCapability request is sent from the server to the client to unregister a
/// previously register capability.
#[derive(Debug)]
pub struct UnregisterCapability(!);

impl Request for UnregisterCapability {
    type Params = UnregistrationParams;
    type Result = ();
    const METHOD: &'static str = "client/unregisterCapability";
}

/// Expensive properties can be filled in by `completionItem/resolve`, but those needed for sorting and
/// filtering (sortText, filterText, insertText, textEdit) must not change during resolve.
#[derive(Debug)]
pub struct Completion(!);

impl Request for Completion {
    type Params = CompletionParams;
    type Result = Option<CompletionResponse>;
    const METHOD: &'static str = "textDocument/completion";
}

/// The request is sent from the client to the server to resolve additional information for a given completion item.
#[derive(Debug)]
pub struct ResolveCompletionItem(!);

impl Request for ResolveCompletionItem {
    type Params = CompletionItem;
    type Result = CompletionItem;
    const METHOD: &'static str = "completionItem/resolve";
}

/// The hover request is sent from the client to the server to request hover information at a given text
/// document position.
#[derive(Debug)]
pub struct HoverRequest(!);

impl Request for HoverRequest {
    type Params = HoverParams;
    type Result = Option<Hover>;
    const METHOD: &'static str = "textDocument/hover";
}

#[derive(Debug)]
pub struct GotoDeclaration(!);
pub type GotoDeclarationParams = GotoDefinitionParams;
pub type GotoDeclarationResponse = GotoDefinitionResponse;

/// The goto declaration request is sent from the client to the server to resolve the declaration location of
/// a symbol at a given text document position.
impl Request for GotoDeclaration {
    type Params = GotoDeclarationParams;
    type Result = Option<GotoDeclarationResponse>;
    const METHOD: &'static str = "textDocument/declaration";
}

/// The goto definition request is sent from the client to the server to resolve the definition location of
/// a symbol at a given text document position.
#[derive(Debug)]
pub struct GotoDefinition(!);

impl Request for GotoDefinition {
    type Params = GotoDefinitionParams;
    type Result = Option<GotoDefinitionResponse>;
    const METHOD: &'static str = "textDocument/definition";
}

/// The references request is sent from the client to the server to resolve project-wide references for the
/// symbol denoted by the given text document position.
#[derive(Debug)]
pub struct References(!);

impl Request for References {
    type Params = ReferenceParams;
    type Result = Option<Vec<Location>>;
    const METHOD: &'static str = "textDocument/references";
}

#[derive(Debug)]
pub struct GotoTypeDefinition(!);

pub type GotoTypeDefinitionParams = GotoDefinitionParams;
pub type GotoTypeDefinitionResponse = GotoDefinitionResponse;

impl Request for GotoTypeDefinition {
    type Params = GotoTypeDefinitionParams;
    type Result = Option<GotoTypeDefinitionResponse>;
    const METHOD: &'static str = "textDocument/typeDefinition";
}

#[derive(Debug)]
pub struct GotoImplementation(!);

pub type GotoImplementationParams = GotoTypeDefinitionParams;
pub type GotoImplementationResponse = GotoDefinitionResponse;

impl Request for GotoImplementation {
    type Params = GotoImplementationParams;
    type Result = Option<GotoImplementationResponse>;
    const METHOD: &'static str = "textDocument/implementation";
}

/// Kept separate from `textDocument/references` since it is allowed to be more fuzzy.
#[derive(Debug)]
pub struct DocumentHighlightRequest(!);

impl Request for DocumentHighlightRequest {
    type Params = DocumentHighlightParams;
    type Result = Option<Vec<DocumentHighlight>>;
    const METHOD: &'static str = "textDocument/documentHighlight";
}

/// The document symbol request is sent from the client to the server to list all symbols found in a given
/// text document.
#[derive(Debug)]
pub struct DocumentSymbolRequest(!);

impl Request for DocumentSymbolRequest {
    type Params = DocumentSymbolParams;
    type Result = Option<DocumentSymbolResponse>;
    const METHOD: &'static str = "textDocument/documentSymbol";
}

/// The workspace symbol request is sent from the client to the server to list project-wide symbols
/// matching the query string.
#[derive(Debug)]
pub struct WorkspaceSymbolRequest(!);

impl Request for WorkspaceSymbolRequest {
    type Params = WorkspaceSymbolParams;
    type Result = Option<WorkspaceSymbolResponse>;
    const METHOD: &'static str = "workspace/symbol";
}

/// The server usually applies resulting changes via `workspace/applyEdit`.
#[derive(Debug)]
pub struct ExecuteCommand(!);

impl Request for ExecuteCommand {
    type Params = ExecuteCommandParams;
    type Result = Option<Value>;
    const METHOD: &'static str = "workspace/executeCommand";
}

/// The workspace/applyEdit request is sent from the server to the client to modify resource on the
/// client side.
#[derive(Debug)]
pub struct ApplyWorkspaceEdit(!);

impl Request for ApplyWorkspaceEdit {
    type Params = ApplyWorkspaceEditParams;
    type Result = ApplyWorkspaceEditResponse;
    const METHOD: &'static str = "workspace/applyEdit";
}

/// Results follow the order of the passed items; `null` for a setting the client can't provide.
#[derive(Debug)]
pub struct WorkspaceConfiguration(!);

impl Request for WorkspaceConfiguration {
    type Params = ConfigurationParams;
    type Result = Vec<Value>;
    const METHOD: &'static str = "workspace/configuration";
}

/// Triggered when the cursor enters a problem marker or the user presses its lightbulb.
#[derive(Debug)]
pub struct CodeActionRequest(!);

impl Request for CodeActionRequest {
    type Params = CodeActionParams;
    type Result = Option<CodeActionResponse>;
    const METHOD: &'static str = "textDocument/codeAction";
}

/// Usually computes `edit` lazily to avoid its cost in `textDocument/codeAction`.
#[derive(Debug)]
pub struct CodeActionResolveRequest(!);

impl Request for CodeActionResolveRequest {
    type Params = CodeAction;
    type Result = CodeAction;
    const METHOD: &'static str = "codeAction/resolve";
}

/// The code lens request is sent from the client to the server to compute code lenses for a given text document.
#[derive(Debug)]
pub struct CodeLensRequest(!);

impl Request for CodeLensRequest {
    type Params = CodeLensParams;
    type Result = Option<Vec<CodeLens>>;
    const METHOD: &'static str = "textDocument/codeLens";
}

/// The code lens resolve request is sent from the client to the server to resolve the command for a
/// given code lens item.
#[derive(Debug)]
pub struct CodeLensResolve(!);

impl Request for CodeLensResolve {
    type Params = CodeLens;
    type Result = CodeLens;
    const METHOD: &'static str = "codeLens/resolve";
}

/// The document links request is sent from the client to the server to request the location of links in a document.
#[derive(Debug)]
pub struct DocumentLinkRequest(!);

impl Request for DocumentLinkRequest {
    type Params = DocumentLinkParams;
    type Result = Option<Vec<DocumentLink>>;
    const METHOD: &'static str = "textDocument/documentLink";
}

/// The document link resolve request is sent from the client to the server to resolve the target of
/// a given document link.
#[derive(Debug)]
pub struct DocumentLinkResolve(!);

impl Request for DocumentLinkResolve {
    type Params = DocumentLink;
    type Result = DocumentLink;
    const METHOD: &'static str = "documentLink/resolve";
}

/// The document formatting request is sent from the server to the client to format a whole document.
#[derive(Debug)]
pub struct Formatting(!);

impl Request for Formatting {
    type Params = DocumentFormattingParams;
    type Result = Option<Vec<TextEdit>>;
    const METHOD: &'static str = "textDocument/formatting";
}

/// The document range formatting request is sent from the client to the server to format a given range in a document.
#[derive(Debug)]
pub struct RangeFormatting(!);

impl Request for RangeFormatting {
    type Params = DocumentRangeFormattingParams;
    type Result = Option<Vec<TextEdit>>;
    const METHOD: &'static str = "textDocument/rangeFormatting";
}

/// The document on type formatting request is sent from the client to the server to format parts of
/// the document during typing.
#[derive(Debug)]
pub struct OnTypeFormatting(!);

impl Request for OnTypeFormatting {
    type Params = DocumentOnTypeFormattingParams;
    type Result = Option<Vec<TextEdit>>;
    const METHOD: &'static str = "textDocument/onTypeFormatting";
}

/// A rename to one range applies to all others if the new content matches the word pattern.
#[derive(Debug)]
pub struct LinkedEditingRange(!);

impl Request for LinkedEditingRange {
    type Params = LinkedEditingRangeParams;
    type Result = Option<LinkedEditingRanges>;
    const METHOD: &'static str = "textDocument/linkedEditingRange";
}

/// The rename request is sent from the client to the server to perform a workspace-wide rename of a symbol.
#[derive(Debug)]
pub struct Rename(!);

impl Request for Rename {
    type Params = RenameParams;
    type Result = Option<WorkspaceEdit>;
    const METHOD: &'static str = "textDocument/rename";
}

/// Along with the range, a color value in RGB is returned.
#[derive(Debug)]
pub struct DocumentColor(!);

impl Request for DocumentColor {
    type Params = DocumentColorParams;
    type Result = Vec<ColorInformation>;
    const METHOD: &'static str = "textDocument/documentColor";
}

#[derive(Debug)]
pub struct FoldingRangeRequest(!);

impl Request for FoldingRangeRequest {
    type Params = FoldingRangeParams;
    type Result = Option<Vec<FoldingRange>>;
    const METHOD: &'static str = "textDocument/foldingRange";
}

#[derive(Debug)]
pub struct PrepareRenameRequest(!);

impl Request for PrepareRenameRequest {
    type Params = TextDocumentPositionParams;
    type Result = Option<PrepareRenameResponse>;
    const METHOD: &'static str = "textDocument/prepareRename";
}

/// Returns null if only a single file is open, an empty array if no folders are configured.
#[derive(Debug)]
pub struct WorkspaceFoldersRequest(!);

impl Request for WorkspaceFoldersRequest {
    type Params = ();
    type Result = Option<Vec<WorkspaceFolder>>;
    const METHOD: &'static str = "workspace/workspaceFolders";
}

/// The `window/workDoneProgress/create` request is sent from the server
/// to the client to ask the client to create a work done progress.
#[derive(Debug)]
pub struct WorkDoneProgressCreate(!);

impl Request for WorkDoneProgressCreate {
    type Params = WorkDoneProgressCreateParams;
    type Result = ();
    const METHOD: &'static str = "window/workDoneProgress/create";
}

pub struct SemanticTokensFullRequest(!);

impl Request for SemanticTokensFullRequest {
    type Params = SemanticTokensParams;
    type Result = Option<SemanticTokensResult>;
    const METHOD: &'static str = "textDocument/semanticTokens/full";
}

pub struct SemanticTokensFullDeltaRequest(!);

impl Request for SemanticTokensFullDeltaRequest {
    type Params = SemanticTokensDeltaParams;
    type Result = Option<SemanticTokensFullDeltaResult>;
    const METHOD: &'static str = "textDocument/semanticTokens/full/delta";
}

/// Asks the client to recompute semantic tokens; it may delay this, e.g. for hidden editors.
pub struct SemanticTokensRefresh(!);

impl Request for SemanticTokensRefresh {
    type Params = ();
    type Result = ();
    const METHOD: &'static str = "workspace/semanticTokens/refresh";
}

/// Asks the client to recompute code lenses; it may delay this, e.g. for hidden editors.
pub struct CodeLensRefresh(!);

impl Request for CodeLensRefresh {
    type Params = ();
    type Result = ();
    const METHOD: &'static str = "workspace/codeLens/refresh";
}

/// The returned edit is applied before renaming; clients may drop slow or failing results to keep renames fast.
pub struct WillRenameFiles(!);

impl Request for WillRenameFiles {
    type Params = RenameFilesParams;
    type Result = Option<WorkspaceEdit>;
    const METHOD: &'static str = "workspace/willRenameFiles";
}

pub struct ShowDocument(!);

impl Request for ShowDocument {
    type Params = ShowDocumentParams;
    type Result = ShowDocumentResult;
    const METHOD: &'static str = "window/showDocument";
}

/// The inlay hints request is sent from the client to the server to compute inlay hints for a given
/// [text document, range] tuple that may be rendered in the editor in place with other text.
pub struct InlayHintRequest(!);

impl Request for InlayHintRequest {
    type Params = InlayHintParams;
    type Result = Option<Vec<InlayHint>>;
    const METHOD: &'static str = "textDocument/inlayHint";
}

/// Usually computes tooltip, location or command lazily to avoid their cost in `textDocument/inlayHint`.
pub struct InlayHintResolveRequest(!);

impl Request for InlayHintResolveRequest {
    type Params = InlayHint;
    type Result = InlayHint;
    const METHOD: &'static str = "inlayHint/resolve";
}

/// Asks the client to recompute inlay hints; it may delay this, e.g. for hidden editors.
pub struct InlayHintRefreshRequest(!);

impl Request for InlayHintRefreshRequest {
    type Params = ();
    type Result = ();
    const METHOD: &'static str = "workspace/inlayHint/refresh";
}

/// Computed for the currently synced version of the document.
#[derive(Debug)]
pub struct DocumentDiagnosticRequest(!);

impl Request for DocumentDiagnosticRequest {
    type Params = DocumentDiagnosticParams;
    type Result = DocumentDiagnosticReportResult;
    const METHOD: &'static str = "textDocument/diagnostic";
}

/// May be long running; with streaming, the last report for a document URI wins.
#[derive(Debug)]
pub struct WorkspaceDiagnosticRequest(!);

impl Request for WorkspaceDiagnosticRequest {
    type Params = WorkspaceDiagnosticParams;
    const METHOD: &'static str = "workspace/diagnostic";
    type Result = WorkspaceDiagnosticReportResult;
}

/// Asks the client to refresh all needed document and workspace diagnostics.
#[derive(Debug)]
pub struct WorkspaceDiagnosticRefresh(!);

impl Request for WorkspaceDiagnosticRefresh {
    type Params = ();
    type Result = ();
    const METHOD: &'static str = "workspace/diagnostic/refresh";
}

#[cfg(test)]
mod tests {
    use serde::de::DeserializeOwned;

    use super::Request;

    fn fake_call<R>()
    where
        R: Request,
        R::Params: serde::Serialize,
        R::Result: DeserializeOwned,
    {
    }

    macro_rules! check_macro {
        ($name:tt) => {
            // check whether the macro name matches the method
            assert_eq!(<lsp_request!($name) as Request>::METHOD, $name);
            // test whether type checking passes for each component
            fake_call::<lsp_request!($name)>();
        };
    }

    #[test]
    fn check_macro_definitions() {
        check_macro!("initialize");
        check_macro!("shutdown");

        check_macro!("window/showDocument");
        check_macro!("window/showMessageRequest");
        check_macro!("window/workDoneProgress/create");

        check_macro!("client/registerCapability");
        check_macro!("client/unregisterCapability");

        check_macro!("textDocument/completion");
        check_macro!("textDocument/hover");
        check_macro!("textDocument/declaration");
        check_macro!("textDocument/definition");
        check_macro!("textDocument/references");
        check_macro!("textDocument/documentHighlight");
        check_macro!("textDocument/documentSymbol");
        check_macro!("textDocument/codeAction");
        check_macro!("textDocument/codeLens");
        check_macro!("textDocument/documentLink");
        check_macro!("textDocument/rangeFormatting");
        check_macro!("textDocument/onTypeFormatting");
        check_macro!("textDocument/formatting");
        check_macro!("textDocument/rename");
        check_macro!("textDocument/documentColor");
        check_macro!("textDocument/foldingRange");
        check_macro!("textDocument/prepareRename");
        check_macro!("textDocument/implementation");
        check_macro!("textDocument/typeDefinition");
        check_macro!("textDocument/linkedEditingRange");
        check_macro!("textDocument/semanticTokens/full");
        check_macro!("textDocument/semanticTokens/full/delta");
        check_macro!("textDocument/inlayHint");
        check_macro!("textDocument/diagnostic");

        check_macro!("workspace/applyEdit");
        check_macro!("workspace/symbol");
        check_macro!("workspace/executeCommand");
        check_macro!("workspace/configuration");
        check_macro!("workspace/diagnostic");
        check_macro!("workspace/diagnostic/refresh");
        check_macro!("workspace/willRenameFiles");
        check_macro!("workspace/workspaceFolders");
        check_macro!("workspace/semanticTokens/refresh");
        check_macro!("workspace/codeLens/refresh");
        check_macro!("workspace/inlayHint/refresh");

        check_macro!("codeAction/resolve");
        check_macro!("codeLens/resolve");
        check_macro!("completionItem/resolve");
        check_macro!("documentLink/resolve");
        check_macro!("inlayHint/resolve");
    }
}
