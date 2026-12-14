use gpui::AnyEntity;

gpui::actions!(
    editor,
    [
        /// Moves cursor up.
        pub MoveUp,
        /// Moves cursor down.
        pub MoveDown,
        /// Reveals the current file in the system file manager.
        pub RevealInFileManager,
        /// Toggles block comment markers for the selected text.
        pub ToggleBlockComments,
        /// Amends the editor text with hint's edit (if sent).
        pub AcceptInlayHint,
        /// Deletes the character before the cursor.
        pub Backspace,
        /// Cancels the current operation.
        pub Cancel,
        /// Cancels pending language server work.
        pub CancelLanguageServerWork,
        /// Confirms the rename operation.
        pub ConfirmRename,
        /// Confirms completion by inserting at cursor.
        pub ConfirmCompletionInsert,
        /// Confirms completion by replacing existing text.
        pub ConfirmCompletionReplace,
        /// Navigates to the first item in the context menu.
        pub ContextMenuFirst,
        /// Navigates to the last item in the context menu.
        pub ContextMenuLast,
        /// Navigates to the next item in the context menu.
        pub ContextMenuNext,
        /// Navigates to the previous item in the context menu.
        pub ContextMenuPrevious,
        /// Converts indentation from tabs to spaces.
        pub ConvertIndentationToSpaces,
        /// Converts indentation from spaces to tabs.
        pub ConvertIndentationToTabs,
        /// Converts selected text to kebab-case.
        pub ConvertToKebabCase,
        /// Converts selected text to lowerCamelCase.
        pub ConvertToLowerCamelCase,
        /// Converts selected text to lowercase.
        pub ConvertToLowerCase,
        /// Toggles the case of selected text.
        pub ConvertToOppositeCase,
        /// Converts selected text to sentence case.
        pub ConvertToSentenceCase,
        /// Converts selected text to snake_case.
        pub ConvertToSnakeCase,
        /// Converts selected text to Title Case.
        pub ConvertToTitleCase,
        /// Converts selected text to UpperCamelCase.
        pub ConvertToUpperCamelCase,
        /// Converts selected text to UPPERCASE.
        pub ConvertToUpperCase,
        /// Base64-encodes the selected text or word under cursor.
        pub ConvertToBase64,
        /// Base64-decodes the selected text or word under cursor.
        pub ConvertFromBase64,
        /// Copies selected text to the clipboard.
        pub Copy,
        /// Copies the current file location to the clipboard.
        pub CopyFileLocation,
        /// Copies the current file name to the clipboard.
        pub CopyFileName,
        /// Cuts selected text to the clipboard.
        pub Cut,
        /// Deletes the character after the cursor.
        pub Delete,
        /// Deletes the current line.
        pub DeleteLine,
        /// Deletes from cursor to end of line.
        pub DeleteToEndOfLine,
        /// Diffs the text stored in the clipboard against the current selection.
        pub DiffClipboardWithSelection,
        /// Displays names of all active cursors.
        /// Duplicates the current line below.
        pub DuplicateLineDown,
        /// Duplicates the current line above.
        pub DuplicateLineUp,
        /// Duplicates the current selection.
        pub DuplicateSelection,
        /// Expands all diff hunks in the editor.
        pub ExpandAllDiffHunks,
        /// Collapses all diff hunks in the editor.
        pub CollapseAllDiffHunks,
        /// Toggles all diff hunks in the editor. Collapses all hunks if any are
        /// currently expanded, otherwise expands all hunks.
        pub ToggleAllDiffHunks,
        /// Finds the next match in the search.
        pub FindNextMatch,
        /// Finds the previous match in the search.
        pub FindPreviousMatch,
        /// Folds the current code block.
        pub Fold,
        /// Folds all foldable regions in the editor.
        pub FoldAll,
        /// Folds the current code block and all its children.
        pub FoldRecursive,
        /// Folds the selected ranges.
        pub FoldSelectedRanges,
        /// Toggles focus back to the last active buffer.
        pub ToggleFocus,
        /// Toggles folding at the current position.
        pub ToggleFold,
        /// Toggles recursive folding at the current position.
        pub ToggleFoldRecursive,
        /// Toggles all folds in a buffer or all excerpts in multibuffer.
        pub ToggleFoldAll,
        /// Hides or shows the references in test code in find-references results.
        pub ToggleTestReferences,
        /// Formats the entire document.
        pub Format,
        /// Formats only the selected text; hidden when the language server lacks range formatting.
        /// Biome formats the whole buffer and drops edits outside the selections; external commands are skipped.
        pub FormatSelections,
        /// Expands the diagnostic under the cursor, if any, in case diagnostics are not
        /// yet active. Otherwise, goes to the next diagnostic in the file.
        pub GoToDiagnostic,
        /// Expands the diagnostic under the cursor, if any, in case diagnostics are not
        /// yet active. Otherwise, goes to the previous diagnostic in the file.
        pub GoToPreviousDiagnostic,
        /// Goes to the next diff hunk.
        pub GoToHunk,
        /// Goes to the previous diff hunk.
        pub GoToPreviousHunk,
        /// Goes to the next change in the file.
        pub GoToNextChange,
        /// Goes to the previous change in the file.
        pub GoToPreviousChange,
        /// Goes to the next symbol.
        pub GoToNextSymbol,
        /// Goes to the previous symbol.
        pub GoToPreviousSymbol,
        /// Goes to the next reference to the symbol under the cursor.
        pub GoToNextReference,
        /// Goes to the previous reference to the symbol under the cursor.
        pub GoToPreviousReference,
        /// Goes to the next document highlight.
        pub GoToNextDocumentHighlight,
        /// Goes to the previous document highlight.
        pub GoToPreviousDocumentHighlight,
        /// Scrolls down by half a page.
        pub HalfPageDown,
        /// Scrolls up by half a page.
        pub HalfPageUp,
        /// Shows hover information for the symbol at cursor.
        pub Hover,
        /// Increases indentation of selected lines.
        pub Indent,
        /// Inserts a UUID v4 at cursor position.
        pub InsertUuidV4,
        /// Inserts a UUID v7 at cursor position.
        pub InsertUuidV7,
        /// Joins the current line with the next line.
        pub JoinLines,
        /// Moves cursor down one line.
        pub LineDown,
        /// Moves cursor up one line.
        pub LineUp,
        /// Moves cursor left.
        pub MoveLeft,
        /// Moves the current line down.
        pub MoveLineDown,
        /// Moves the current line up.
        pub MoveLineUp,
        /// Moves cursor right.
        pub MoveRight,
        /// Moves cursor to the beginning of the document.
        pub MoveToBeginning,
        /// Moves cursor to the enclosing bracket.
        pub MoveToEnclosingBracket,
        /// Selects inside the nearest enclosing brackets or quotes; repeating expands to the next pair.
        pub SelectInsideDelimiters,
        /// Selects the nearest enclosing brackets or quotes with their content; repeating expands to the next pair.
        pub SelectAroundDelimiters,
        /// Moves cursor to the end of the document.
        pub MoveToEnd,
        /// Moves cursor to the end of the paragraph.
        pub MoveToEndOfParagraph,
        /// Moves cursor to the start of the next comment paragraph.
        pub MoveToNextCommentParagraph,
        /// Moves cursor to the end of the next subword.
        pub MoveToNextSubwordEnd,
        /// Moves cursor to the end of the next word.
        pub MoveToNextWordEnd,
        /// Moves cursor to the start of the previous comment paragraph.
        pub MoveToPreviousCommentParagraph,
        /// Moves cursor to the start of the previous subword.
        pub MoveToPreviousSubwordStart,
        /// Moves cursor to the start of the previous word.
        pub MoveToPreviousWordStart,
        /// Moves cursor to the start of the paragraph.
        pub MoveToStartOfParagraph,
        /// Moves cursor to the start of the current excerpt.
        pub MoveToStartOfExcerpt,
        /// Moves cursor to the start of the next excerpt.
        pub MoveToStartOfNextExcerpt,
        /// Moves cursor to the end of the current excerpt.
        pub MoveToEndOfExcerpt,
        /// Moves cursor to the end of the previous excerpt.
        pub MoveToEndOfPreviousExcerpt,
        /// Moves cursor to the start of the next larger syntax node.
        pub MoveToStartOfLargerSyntaxNode,
        /// Moves cursor to the end of the next larger syntax node.
        pub MoveToEndOfLargerSyntaxNode,
        /// Inserts a new line and moves cursor to it.
        pub Newline,
        /// Inserts a new line above the current line.
        pub NewlineAbove,
        /// Inserts a new line below the current line.
        pub NewlineBelow,
        /// Scrolls to the next screen.
        pub NextScreen,
        /// Goes to the next snippet tabstop if one exists.
        pub NextSnippetTabstop,
        /// Opens the context menu at cursor position.
        pub OpenContextMenu,
        /// Opens the file whose name is selected in the editor.
        pub OpenSelectedFilename,
        /// Opens all selections in a multibuffer.
        pub OpenSelectionsInMultibuffer,
        /// Opens the URL at cursor position.
        pub OpenUrl,
        /// Organizes import statements.
        pub OrganizeImports,
        /// Decreases indentation of selected lines.
        pub Outdent,
        /// Automatically adjusts indentation based on context.
        pub AutoIndent,
        /// Scrolls down by one page.
        pub PageDown,
        /// Scrolls up by one page.
        pub PageUp,
        /// Pastes from clipboard.
        pub Paste,
        /// Goes to the previous snippet tabstop if one exists.
        pub PreviousSnippetTabstop,
        /// Redoes the last undone edit.
        pub Redo,
        /// Redoes the last selection change.
        pub RedoSelection,
        /// Renames the symbol at cursor.
        pub Rename,
        /// Restarts the language server for the current file.
        pub RestartLanguageServer,
        /// Reloads the file from disk.
        pub ReloadFile,
        /// Scrolls the cursor to the bottom of the viewport.
        pub ScrollCursorBottom,
        /// Scrolls the cursor to the center of the viewport.
        pub ScrollCursorCenter,
        /// Cycles cursor position between center, top, and bottom.
        pub ScrollCursorCenterTopBottom,
        /// Scrolls the cursor to the top of the viewport.
        pub ScrollCursorTop,
        /// Selects all text in the editor.
        pub SelectAll,
        /// Selects all matches of the current selection.
        pub SelectAllMatches,
        /// Selects to the start of the current excerpt.
        pub SelectToStartOfExcerpt,
        /// Selects to the start of the next excerpt.
        pub SelectToStartOfNextExcerpt,
        /// Selects to the end of the current excerpt.
        pub SelectToEndOfExcerpt,
        /// Selects to the end of the previous excerpt.
        pub SelectToEndOfPreviousExcerpt,
        /// Extends selection down.
        pub SelectDown,
        /// Selects the enclosing symbol.
        pub SelectEnclosingSymbol,
        /// Selects to the start of the next larger syntax node.
        pub SelectToStartOfLargerSyntaxNode,
        /// Selects to the end of the next larger syntax node.
        pub SelectToEndOfLargerSyntaxNode,
        /// Selects the next larger syntax node.
        pub SelectLargerSyntaxNode,
        /// Extends selection left.
        pub SelectLeft,
        /// Selects the current line.
        pub SelectLine,
        /// Extends selection down by one page.
        pub SelectPageDown,
        /// Extends selection up by one page.
        pub SelectPageUp,
        /// Extends selection right.
        pub SelectRight,
        /// Selects the next smaller syntax node.
        pub SelectSmallerSyntaxNode,
        /// Selects to the beginning of the document.
        pub SelectToBeginning,
        /// Selects to the end of the document.
        pub SelectToEnd,
        /// Selects to the end of the paragraph.
        pub SelectToEndOfParagraph,
        /// Selects to the end of the next subword.
        pub SelectToNextSubwordEnd,
        /// Selects to the end of the next word.
        pub SelectToNextWordEnd,
        /// Selects to the start of the previous subword.
        pub SelectToPreviousSubwordStart,
        /// Selects to the start of the previous word.
        pub SelectToPreviousWordStart,
        /// Selects to the start of the paragraph.
        pub SelectToStartOfParagraph,
        /// Extends selection up.
        pub SelectUp,
        /// Shows code completion suggestions at the cursor position.
        pub ShowCompletions,
        /// Shows the system character palette.
        pub ShowCharacterPalette,
        /// Shows word completions.
        pub ShowWordCompletions,
        /// Sorts selected lines by length.
        pub SortLinesByLength,
        /// Sorts selected lines case-insensitively.
        pub SortLinesCaseInsensitive,
        /// Sorts selected lines case-sensitively.
        pub SortLinesCaseSensitive,
        /// Stops the language server for the current file.
        pub StopLanguageServer,
        /// Inserts a tab character or indents.
        pub Tab,
        /// Removes a tab character or outdents.
        pub Backtab,
        /// Toggles the case of selected text.
        pub ToggleCase,
        /// Opens the git commit for the blame at cursor.
        pub OpenGitBlameCommit,
        /// Opens a blame of the file at the revision of the blame entry at cursor.
        pub BlameRevision,
        /// Opens a blame of the file at the revision preceding the blame entry at cursor.
        pub BlamePreviousRevision,
        /// Toggles all diagnostics in this editor: underlines, inline messages, and navigation.
        pub ToggleDiagnostics,
        /// Toggles diff display for selected hunks.
        pub ToggleSelectedDiffHunks,
        /// Toggles soft wrap mode.
        pub ToggleSoftWrap,
        /// Undoes the last edit.
        pub Undo,
        /// Undoes the last selection change.
        pub UndoSelection,
        /// Unfolds all folded regions.
        pub UnfoldAll,
        /// Unfolds lines at cursor.
        pub UnfoldLines,
        /// Unfolds recursively at cursor.
        pub UnfoldRecursive,
        /// Removes duplicate lines (case-insensitive).
        pub UniqueLinesCaseInsensitive,
        /// Removes duplicate lines (case-sensitive).
        pub UniqueLinesCaseSensitive,
        /// Removes the surrounding syntax node (for example brackets, or closures)
        /// from the current selections.
        pub UnwrapSyntaxNode,
        /// Wraps selections in tag specified by language.
        pub WrapSelectionsInTag,
        /// Aligns selections from different rows into the same column
        pub AlignSelections,
        pub ToggleSplitDiff,
        /// Expands all excerpts with selections.
        pub ExpandExcerpts,
        /// Expands excerpts above the current position.
        pub ExpandExcerptsUp,
        /// Expands excerpts below the current position.
        pub ExpandExcerptsDown,
        /// Deletes from the cursor to the beginning of the current line.
        pub DeleteToBeginningOfLine,
        /// Deletes from the cursor to the end of the next subword.
        /// Stops before the end of the next subword, if whitespace sequences of length >= 2 are encountered.
        pub DeleteToNextSubwordEnd,
        /// Deletes from the cursor to the start of the previous subword.
        /// Stops before the start of the previous subword, if whitespace sequences of length >= 2 are encountered.
        pub DeleteToPreviousSubwordStart,
        /// Cuts from cursor to end of line.
        pub CutToEndOfLine,
        /// Splits selection into individual lines.
        pub SplitSelectionIntoLines,
        /// Composes multiple completion suggestions into a single completion.
        pub ComposeCompletion,
        /// Goes to the definition of the symbol at cursor.
        pub GoToDefinition,
        /// Goes to the implementation of the symbol at cursor.
        pub GoToImplementation,
        /// Goes to the type definition of the symbol at cursor.
        pub GoToTypeDefinition,
        /// Finds all references to the symbol at cursor.
        pub FindAllReferences,
    ]
    with_fields [
        SelectNext,
        SelectPrevious,
        MoveToBeginningOfLine,
        SelectToBeginningOfLine,
        MovePageUp,
        MovePageDown,
        MoveToEndOfLine,
        SelectToEndOfLine,
        ToggleCodeActions,
        ConfirmCompletion,
        ConfirmCodeAction,
        ToggleComments,
        DeleteToNextWordEnd,
        DeleteToPreviousWordStart,
        AddSelectionAbove,
        AddSelectionBelow,
    ]
    no_build [
        HandleInput,
    ]
    no_register [
        DiffClipboardWithSelectionData,
    ]
);

/// Selects the next occurrence of the current selection.
#[derive(PartialEq, Eq, Clone, Default)]
pub struct SelectNext {
    pub replace_newest: bool,
}

/// Selects the previous occurrence of the current selection.
#[derive(PartialEq, Eq, Clone, Default)]
pub struct SelectPrevious {
    pub replace_newest: bool,
}

/// Moves the cursor to the beginning of the current line.
#[derive(PartialEq, Eq, Clone)]
pub struct MoveToBeginningOfLine {
    pub stop_at_soft_wraps: bool,
    pub stop_at_indent: bool,
}

impl Default for MoveToBeginningOfLine {
    fn default() -> MoveToBeginningOfLine {
        MoveToBeginningOfLine { stop_at_soft_wraps: true, stop_at_indent: false }
    }
}

/// Selects from the cursor to the beginning of the current line.
#[derive(PartialEq, Eq, Clone, Default)]
pub struct SelectToBeginningOfLine {
    pub stop_at_soft_wraps: bool,
    pub stop_at_indent: bool,
}

/// Moves the cursor up by one page.
#[derive(PartialEq, Eq, Clone, Default)]
pub struct MovePageUp {
    pub center_cursor: bool,
}

/// Moves the cursor down by one page.
#[derive(PartialEq, Eq, Clone, Default)]
pub struct MovePageDown {
    pub center_cursor: bool,
}

/// Moves the cursor to the end of the current line.
#[derive(PartialEq, Eq, Clone)]
pub struct MoveToEndOfLine {
    pub stop_at_soft_wraps: bool,
}

impl Default for MoveToEndOfLine {
    fn default() -> MoveToEndOfLine {
        MoveToEndOfLine { stop_at_soft_wraps: true }
    }
}

/// Selects from the cursor to the end of the current line.
#[derive(PartialEq, Eq, Clone, Default)]
pub struct SelectToEndOfLine {
    pub stop_at_soft_wraps: bool,
}

/// Toggles the display of available code actions at the cursor position.
#[derive(PartialEq, Eq, Clone, Default)]
pub struct ToggleCodeActions {
    // Source from which the action was deployed.
    pub deployed_from: Option<CodeActionSource>,
    // Run first available task if there is only one.
    pub quick_launch: bool,
}

/// Where a code actions menu was opened from, with the display row of the indicator.
#[derive(PartialEq, Eq, Clone, Debug)]
pub enum CodeActionSource {
    Indicator(u32),
    RunMenu(u32),
}

/// Confirms and accepts the currently selected completion suggestion.
#[derive(PartialEq, Eq, Clone, Default)]
pub struct ConfirmCompletion {
    pub item_ix: Option<usize>,
}

/// Confirms and applies the currently selected code action.
#[derive(PartialEq, Eq, Clone, Default)]
pub struct ConfirmCodeAction {
    pub item_ix: Option<usize>,
}

/// Toggles comment markers for the selected lines.
#[derive(PartialEq, Eq, Clone)]
pub struct ToggleComments {
    pub advance_downwards: bool,
    pub ignore_indent: bool,
    /// Whether to add comment markers to blank lines inside a multi-line
    /// selection. A line of only whitespace counts as blank. Defaults to true.
    pub comment_empty_lines: bool,
}

// `Default` is written out rather than derived because `comment_empty_lines`
// defaults to true.
impl Default for ToggleComments {
    fn default() -> Self {
        Self { advance_downwards: false, ignore_indent: false, comment_empty_lines: true }
    }
}

/// Handles text input in the editor.
#[derive(PartialEq, Eq, Clone, Default)]
pub struct HandleInput(pub String);

/// Deletes from the cursor to the end of the next word.
/// Stops before the end of the next word, if whitespace sequences of length >= 2 are encountered.
#[derive(PartialEq, Eq, Clone, Default)]
pub struct DeleteToNextWordEnd {
    pub ignore_newlines: bool,
    // Whether to stop before the end of the next word, if language-defined bracket is encountered.
    pub ignore_brackets: bool,
}

/// Deletes from the cursor to the start of the previous word.
/// Stops before the start of the previous word, if whitespace sequences of length >= 2 are encountered.
#[derive(PartialEq, Eq, Clone, Default)]
pub struct DeleteToPreviousWordStart {
    pub ignore_newlines: bool,
    // Whether to stop before the start of the previous word, if language-defined bracket is encountered.
    pub ignore_brackets: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub struct DiffClipboardWithSelectionData {
    pub clipboard_text: String,
    /// The editor the selection was taken from.
    pub editor: AnyEntity,
}

/// Adds a cursor above the current selection.
#[derive(PartialEq, Eq, Clone)]
pub struct AddSelectionAbove {
    pub skip_soft_wrap: bool,
}

impl Default for AddSelectionAbove {
    fn default() -> AddSelectionAbove {
        AddSelectionAbove { skip_soft_wrap: true }
    }
}

/// Adds a cursor below the current selection.
#[derive(PartialEq, Eq, Clone)]
pub struct AddSelectionBelow {
    pub skip_soft_wrap: bool,
}

impl Default for AddSelectionBelow {
    fn default() -> AddSelectionBelow {
        AddSelectionBelow { skip_soft_wrap: true }
    }
}

#[cfg(test)]
mod tests {
    use super::CodeActionSource;
    use super::ToggleCodeActions;
    use super::ToggleComments;

    #[test]
    fn code_action_source_compares_kind_and_row() {
        assert_eq!(CodeActionSource::Indicator(3), CodeActionSource::Indicator(3));
        assert_ne!(CodeActionSource::Indicator(3), CodeActionSource::Indicator(4));
        assert_ne!(CodeActionSource::Indicator(3), CodeActionSource::RunMenu(3));
    }

    #[test]
    fn toggle_code_actions_defaults_to_the_cursor() {
        let action = ToggleCodeActions::default();
        assert_eq!(action.deployed_from, None);
        assert!(!action.quick_launch);
    }

    #[test]
    fn written_out_defaults() {
        assert!(ToggleComments::default().comment_empty_lines);
    }
}
