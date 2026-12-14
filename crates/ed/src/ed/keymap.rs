//! The complete macOS keymap. Edit these bindings and rebuild to change shortcuts.
use std::rc::Rc;

use gpui::Action;
use gpui::KeyBinding;
use gpui::KeyBindingContextPredicate;

/// Emits bindings straight into gpui `KeyBinding`s. A binding in a deeper context wins; at the same
/// depth, the later binding wins. Only the US layout is supported, so keys are never remapped.
struct Keymap {
    bindings: Vec<KeyBinding>,
    context: Option<Rc<KeyBindingContextPredicate>>,
}

impl Keymap {
    fn group(&mut self, context: Option<&str>) {
        self.context = context.map(|context| {
            KeyBindingContextPredicate::parse(context)
                .unwrap_or_else(|error| panic!("invalid built-in context {context}: {error}"))
                .into()
        });
    }

    fn bind(&mut self, keystrokes: &str, action: impl Action) {
        let binding = KeyBinding::load(keystrokes, Box::new(action), self.context.clone())
            .unwrap_or_else(|error| panic!("invalid built-in keystrokes {keystrokes}: {error}"));
        self.bindings.push(binding);
    }
}

#[expect(clippy::too_many_lines, reason = "the whole default keymap as one flat table")]
pub(super) fn keymap() -> Vec<KeyBinding> {
    let mut k = Keymap { bindings: Vec::with_capacity(512), context: None };
    k.group(None);
    k.bind("home", actions::menu::SelectFirst);
    k.bind("shift-pageup", actions::menu::SelectFirst);
    k.bind("pageup", actions::menu::SelectFirst);
    k.bind("cmd-up", actions::menu::SelectFirst);
    k.bind("end", actions::menu::SelectLast);
    k.bind("shift-pagedown", actions::menu::SelectLast);
    k.bind("pagedown", actions::menu::SelectLast);
    k.bind("cmd-down", actions::menu::SelectLast);
    k.bind("tab", actions::menu::SelectNext);
    k.bind("ctrl-n", actions::menu::SelectNext);
    k.bind("down", actions::menu::SelectNext);
    k.bind("shift-tab", actions::menu::SelectPrevious);
    k.bind("ctrl-p", actions::menu::SelectPrevious);
    k.bind("up", actions::menu::SelectPrevious);
    k.bind("enter", actions::menu::Confirm);
    k.bind("ctrl-enter", actions::menu::SecondaryConfirm);
    k.bind("cmd-enter", actions::menu::SecondaryConfirm);
    k.bind("cmd-escape", actions::menu::Cancel);
    k.bind("ctrl-escape", actions::menu::Cancel);
    k.bind("ctrl-c", actions::menu::Cancel);
    k.bind("escape", actions::menu::Cancel);
    k.bind("alt-shift-enter", actions::menu::Restart);
    k.bind("cmd-shift-w", actions::workspace::CloseWindow);
    k.bind("shift-escape", actions::workspace::ToggleZoom);
    k.bind("cmd-o", actions::workspace::Open::default());
    k.bind("cmd-[", actions::workspace::GoBack);
    k.bind("cmd-]", actions::workspace::GoForward);
    k.bind("cmd-=", actions::ed::IncreaseBufferFontSize);
    k.bind("cmd-+", actions::ed::IncreaseBufferFontSize);
    k.bind("cmd--", actions::ed::DecreaseBufferFontSize);
    k.bind("cmd-0", actions::ed::ResetBufferFontSize);
    k.bind("cmd-q", actions::ed::Quit);
    k.bind("cmd-h", actions::ed::Hide);
    k.bind("alt-cmd-h", actions::ed::HideOthers);
    k.bind("cmd-m", actions::ed::Minimize);
    k.bind("ctrl-cmd-l", actions::lsp_tool::ToggleMenu);

    k.group(Some("menu"));
    k.bind("right", actions::menu::SelectChild);
    k.bind("left", actions::menu::SelectParent);

    k.group(Some("Editor"));
    k.bind("escape", actions::editor::Cancel);
    k.bind("shift-backspace", actions::editor::Backspace);
    k.bind("ctrl-h", actions::editor::Backspace);
    k.bind("backspace", actions::editor::Backspace);
    k.bind("ctrl-d", actions::editor::Delete);
    k.bind("delete", actions::editor::Delete);
    k.bind("tab", actions::editor::Tab);
    k.bind("shift-tab", actions::editor::Backtab);
    k.bind("cmd-backspace", actions::editor::DeleteToBeginningOfLine);
    k.bind("cmd-delete", actions::editor::DeleteToEndOfLine);
    k.bind(
        "alt-backspace",
        actions::editor::DeleteToPreviousWordStart { ignore_newlines: false, ignore_brackets: false },
    );
    k.bind("ctrl-w", actions::editor::DeleteToPreviousWordStart { ignore_newlines: false, ignore_brackets: false });
    k.bind("alt-delete", actions::editor::DeleteToNextWordEnd { ignore_newlines: false, ignore_brackets: false });
    k.bind("cmd-x", actions::editor::Cut);
    k.bind("cmd-c", actions::editor::Copy);
    k.bind("cmd-v", actions::editor::Paste);
    k.bind("cmd-z", actions::editor::Undo);
    k.bind("cmd-shift-z", actions::editor::Redo);
    k.bind("up", actions::editor::MoveUp);
    k.bind("ctrl-up", actions::editor::MoveToStartOfParagraph);
    k.bind("pageup", actions::editor::MovePageUp::default());
    k.bind("shift-pageup", actions::editor::SelectPageUp);
    k.bind("cmd-pageup", actions::editor::PageUp);
    k.bind("ctrl-pageup", actions::editor::LineUp);
    k.bind("down", actions::editor::MoveDown);
    k.bind("ctrl-down", actions::editor::MoveToEndOfParagraph);
    k.bind("pagedown", actions::editor::MovePageDown::default());
    k.bind("shift-pagedown", actions::editor::SelectPageDown);
    k.bind("cmd-pagedown", actions::editor::PageDown);
    k.bind("ctrl-pagedown", actions::editor::LineDown);
    k.bind("ctrl-p", actions::editor::MoveUp);
    k.bind("ctrl-n", actions::editor::MoveDown);
    k.bind("ctrl-b", actions::editor::MoveLeft);
    k.bind("left", actions::editor::MoveLeft);
    k.bind("ctrl-f", actions::editor::MoveRight);
    k.bind("right", actions::editor::MoveRight);
    k.bind("ctrl-l", actions::editor::ScrollCursorCenter);
    k.bind("alt-left", actions::editor::MoveToPreviousWordStart);
    k.bind("alt-right", actions::editor::MoveToNextWordEnd);
    k.bind("cmd-left", actions::editor::MoveToBeginningOfLine { stop_at_soft_wraps: true, stop_at_indent: true });
    k.bind("ctrl-a", actions::editor::MoveToBeginningOfLine { stop_at_soft_wraps: false, stop_at_indent: true });
    k.bind("home", actions::editor::MoveToBeginningOfLine { stop_at_soft_wraps: true, stop_at_indent: true });
    k.bind("cmd-right", actions::editor::MoveToEndOfLine { stop_at_soft_wraps: true });
    k.bind("ctrl-e", actions::editor::MoveToEndOfLine { stop_at_soft_wraps: false });
    k.bind("end", actions::editor::MoveToEndOfLine { stop_at_soft_wraps: true });
    k.bind("cmd-up", actions::editor::MoveToBeginning);
    k.bind("cmd-down", actions::editor::MoveToEnd);
    k.bind("cmd-home", actions::editor::MoveToBeginning);
    k.bind("cmd-end", actions::editor::MoveToEnd);
    k.bind("shift-up", actions::editor::SelectUp);
    k.bind("ctrl-shift-p", actions::editor::SelectUp);
    k.bind("shift-down", actions::editor::SelectDown);
    k.bind("ctrl-shift-n", actions::editor::SelectDown);
    k.bind("shift-left", actions::editor::SelectLeft);
    k.bind("ctrl-shift-b", actions::editor::SelectLeft);
    k.bind("shift-right", actions::editor::SelectRight);
    k.bind("ctrl-shift-f", actions::editor::SelectRight);
    k.bind("alt-shift-left", actions::editor::SelectToPreviousWordStart);
    k.bind("alt-shift-right", actions::editor::SelectToNextWordEnd);
    k.bind("ctrl-shift-up", actions::editor::SelectToStartOfParagraph);
    k.bind("ctrl-shift-down", actions::editor::SelectToEndOfParagraph);
    k.bind("cmd-shift-up", actions::editor::SelectToBeginning);
    k.bind("cmd-shift-down", actions::editor::SelectToEnd);
    k.bind("cmd-a", actions::editor::SelectAll);
    k.bind("cmd-l", actions::editor::SelectLine);
    k.bind("cmd-shift-i", actions::editor::Format);
    k.bind("alt-shift-o", actions::editor::OrganizeImports);
    k.bind(
        "cmd-shift-left",
        actions::editor::SelectToBeginningOfLine { stop_at_soft_wraps: true, stop_at_indent: true },
    );
    k.bind("shift-home", actions::editor::SelectToBeginningOfLine { stop_at_soft_wraps: true, stop_at_indent: true });
    k.bind("ctrl-shift-a", actions::editor::SelectToBeginningOfLine { stop_at_soft_wraps: true, stop_at_indent: true });
    k.bind("cmd-shift-right", actions::editor::SelectToEndOfLine { stop_at_soft_wraps: true });
    k.bind("shift-end", actions::editor::SelectToEndOfLine { stop_at_soft_wraps: true });
    k.bind("ctrl-shift-e", actions::editor::SelectToEndOfLine { stop_at_soft_wraps: true });
    k.bind("ctrl-v", actions::editor::MovePageDown { center_cursor: true });
    k.bind("ctrl-shift-v", actions::editor::MovePageUp { center_cursor: true });
    k.bind("ctrl-cmd-space", actions::editor::ShowCharacterPalette);
    k.bind("cmd-'", actions::editor::ToggleSelectedDiffHunks);
    k.bind("cmd-\"", actions::editor::ExpandAllDiffHunks);

    k.group(Some("Editor && mode == full"));
    k.bind("shift-enter", actions::editor::Newline);
    k.bind("enter", actions::editor::Newline);
    k.bind("cmd-enter", actions::editor::NewlineBelow);
    k.bind("cmd-shift-enter", actions::editor::NewlineAbove);
    k.bind("cmd-f", actions::buffer_search::Deploy::default());
    k.bind("cmd-e", actions::buffer_search::UseSelectionForFind);
    k.bind("cmd-alt-e", actions::editor::SelectEnclosingSymbol);
    k.bind("alt-enter", actions::editor::OpenSelectionsInMultibuffer);
    k.bind("alt-cmd-f", actions::text_finder::Toggle);

    k.group(Some("Editor && multibuffer"));
    k.bind("cmd-up", actions::editor::MoveToStartOfExcerpt);
    k.bind("cmd-down", actions::editor::MoveToStartOfNextExcerpt);
    k.bind("cmd-shift-up", actions::editor::SelectToStartOfExcerpt);
    k.bind("cmd-shift-down", actions::editor::SelectToStartOfNextExcerpt);
    k.bind("shift-enter", actions::editor::ExpandExcerpts);

    k.group(Some("Editor && mode == auto_height"));
    k.bind("ctrl-enter", actions::editor::Newline);
    k.bind("shift-enter", actions::editor::Newline);
    k.bind("ctrl-shift-enter", actions::editor::NewlineBelow);

    k.group(Some("Markdown"));
    k.bind("cmd-c", actions::markdown::Copy);

    k.group(Some("Editor"));
    k.bind("cmd-alt-z", actions::git::Restore);
    k.bind("cmd-alt-y", actions::git::ToggleStaged);
    k.bind("cmd-y", actions::git::StageAndNext);
    k.bind("cmd-shift-y", actions::git::UnstageAndNext);

    k.group(Some("BufferSearchBar"));
    k.bind("escape", actions::buffer_search::Dismiss);
    k.bind("tab", actions::buffer_search::FocusEditor);
    k.bind("enter", actions::search::SelectNextMatch);
    k.bind("shift-enter", actions::search::SelectPreviousMatch);
    k.bind("alt-enter", actions::search::SelectAllMatches);
    k.bind("cmd-f", actions::search::FocusSearch);
    k.bind("alt-cmd-f", actions::text_finder::Toggle);

    k.group(Some("BufferSearchBar > Editor"));
    k.bind("tab", actions::search::FocusNextField);
    k.bind("shift-tab", actions::search::FocusPreviousField);

    k.group(Some("BufferSearchBar && in_replace > Editor"));
    k.bind("enter", actions::search::ReplaceNext);
    k.bind("cmd-enter", actions::search::ReplaceAll);

    k.group(Some("BufferSearchBar && !in_replace > Editor"));
    k.bind("shift-enter", actions::search::SelectPreviousMatch);
    k.bind("up", actions::search::PreviousHistoryQuery);
    k.bind("down", actions::search::NextHistoryQuery);

    k.group(Some("ProjectSearchBar"));
    k.bind("escape", actions::project_search::ToggleFocus);
    k.bind("cmd-shift-j", actions::project_search::ToggleFilters);
    k.bind("cmd-r", actions::project_search::Refresh);
    k.bind("cmd-shift-enter", actions::project_search::ToggleAllSearchResults);
    k.bind("cmd-shift-f", actions::search::FocusSearch);
    k.bind("cmd-shift-h", actions::search::ToggleReplace);
    k.bind("alt-cmd-g", actions::search::ToggleRegex);
    k.bind("alt-cmd-x", actions::search::ToggleRegex);
    k.bind("alt-cmd-f", actions::project_search::OpenTextFinder);

    k.group(Some("ProjectSearchBar > Editor"));
    k.bind("tab", actions::search::FocusNextField);
    k.bind("shift-tab", actions::search::FocusPreviousField);
    k.bind("shift-enter", actions::search::SelectPreviousMatch);
    k.bind("up", actions::search::PreviousHistoryQuery);
    k.bind("down", actions::search::NextHistoryQuery);

    k.group(Some("ProjectSearchBar && in_replace > Editor"));
    k.bind("enter", actions::search::ReplaceNext);
    k.bind("cmd-enter", actions::search::ReplaceAll);

    k.group(Some("ProjectSearchView"));
    k.bind("escape", actions::project_search::ToggleFocus);
    k.bind("cmd-shift-j", actions::project_search::ToggleFilters);
    k.bind("cmd-r", actions::project_search::Refresh);
    k.bind("cmd-shift-enter", actions::project_search::ToggleAllSearchResults);
    k.bind("cmd-shift-h", actions::search::ToggleReplace);
    k.bind("alt-cmd-g", actions::search::ToggleRegex);
    k.bind("alt-cmd-x", actions::search::ToggleRegex);
    k.bind("alt-cmd-f", actions::project_search::OpenTextFinder);

    k.group(Some("Pane"));
    k.bind("alt-cmd-left", actions::pane::ActivatePreviousItem);
    k.bind("cmd-{", actions::pane::ActivatePreviousItem);
    k.bind("alt-cmd-right", actions::pane::ActivateNextItem);
    k.bind("cmd-}", actions::pane::ActivateNextItem);
    k.bind("ctrl-shift-pageup", actions::pane::SwapItemLeft);
    k.bind("ctrl-shift-pagedown", actions::pane::SwapItemRight);
    k.bind("alt-cmd-t", actions::pane::CloseOtherItems { close_pinned: false, ..Default::default() });
    k.bind("ctrl-alt-cmd-w", actions::workspace::CloseInactiveTabsAndPanes);
    k.bind("cmd-f", actions::project_search::ToggleFocus);
    k.bind("cmd-g", actions::search::SelectNextMatch);
    k.bind("cmd-shift-g", actions::search::SelectPreviousMatch);
    k.bind("cmd-shift-h", actions::search::ToggleReplace);
    k.bind("alt-enter", actions::search::SelectAllMatches);
    k.bind("alt-cmd-c", actions::search::ToggleCaseSensitive);
    k.bind("alt-cmd-w", actions::search::ToggleWholeWord);
    k.bind("alt-cmd-x", actions::search::ToggleRegex);

    k.group(Some("Editor"));
    k.bind("cmd-ctrl-p", actions::editor::AddSelectionAbove { skip_soft_wrap: false });
    k.bind("cmd-alt-up", actions::editor::AddSelectionAbove { skip_soft_wrap: true });
    k.bind("cmd-ctrl-n", actions::editor::AddSelectionBelow { skip_soft_wrap: false });
    k.bind("cmd-alt-down", actions::editor::AddSelectionBelow { skip_soft_wrap: true });
    k.bind("cmd-shift-k", actions::editor::DeleteLine);
    k.bind("alt-up", actions::editor::MoveLineUp);
    k.bind("alt-down", actions::editor::MoveLineDown);
    k.bind("alt-shift-up", actions::editor::DuplicateLineUp);
    k.bind("alt-shift-down", actions::editor::DuplicateLineDown);
    k.bind("cmd-ctrl-left", actions::editor::SelectSmallerSyntaxNode);
    k.bind("cmd-ctrl-right", actions::editor::SelectLargerSyntaxNode);
    k.bind("ctrl-shift-right", actions::editor::SelectLargerSyntaxNode);
    k.bind("ctrl-shift-left", actions::editor::SelectSmallerSyntaxNode);
    k.bind("cmd-d", actions::editor::SelectNext { replace_newest: false });
    k.bind("cmd-shift-l", actions::editor::SelectAllMatches);
    k.bind("cmd-f2", actions::editor::SelectAllMatches);
    k.bind("ctrl-cmd-d", actions::editor::SelectPrevious { replace_newest: false });
    k.bind(
        "cmd-/",
        actions::editor::ToggleComments { advance_downwards: false, comment_empty_lines: true, ..Default::default() },
    );
    k.bind("shift-alt-a", actions::editor::ToggleBlockComments);
    k.bind("f8", actions::editor::GoToDiagnostic);
    k.bind("shift-f8", actions::editor::GoToPreviousDiagnostic);
    k.bind("f2", actions::editor::Rename);
    k.bind("f12", actions::editor::GoToDefinition);
    k.bind("cmd-f12", actions::editor::GoToTypeDefinition);
    k.bind("shift-f12", actions::editor::GoToImplementation);
    k.bind("alt-shift-f12", actions::editor::FindAllReferences);
    k.bind("cmd-|", actions::editor::MoveToEnclosingBracket);
    k.bind("ctrl-m", actions::editor::MoveToEnclosingBracket);
    k.bind("alt-cmd-[", actions::editor::Fold);
    k.bind("alt-cmd-]", actions::editor::UnfoldLines);
    k.bind("ctrl-space", actions::editor::ShowCompletions);
    k.bind("ctrl-shift-space", actions::editor::ShowWordCompletions);
    k.bind("cmd-.", actions::editor::ToggleCodeActions::default());
    k.bind("cmd-\\", actions::pane::SplitRight);

    k.group(Some("Editor"));
    k.bind("cmd-shift-v", actions::preview::OpenPreview);

    k.group(Some("Editor && mode == full"));
    k.bind("ctrl-g", actions::go_to_line::ToggleGoToLine);
    k.bind("cmd-shift-backspace", actions::editor::GoToPreviousChange);
    k.bind("cmd-shift-alt-backspace", actions::editor::GoToNextChange);

    k.group(Some("Pane"));
    k.bind("ctrl-1", actions::pane::ActivateItem(0));
    k.bind("ctrl-2", actions::pane::ActivateItem(1));
    k.bind("ctrl-3", actions::pane::ActivateItem(2));
    k.bind("ctrl-4", actions::pane::ActivateItem(3));
    k.bind("ctrl-5", actions::pane::ActivateItem(4));
    k.bind("ctrl-6", actions::pane::ActivateItem(5));
    k.bind("ctrl-7", actions::pane::ActivateItem(6));
    k.bind("ctrl-8", actions::pane::ActivateItem(7));
    k.bind("ctrl-9", actions::pane::ActivateItem(8));
    k.bind("ctrl-0", actions::pane::ActivateLastItem);

    k.group(Some("Workspace"));
    k.bind("f6", actions::workspace::FocusNextPart);
    k.bind("shift-f6", actions::workspace::FocusPreviousPart);
    k.bind("cmd-f6", actions::workspace::FocusNextPart);
    k.bind("fn-f", actions::ed::ToggleFullScreen);
    k.bind("ctrl-cmd-f", actions::ed::ToggleFullScreen);
    k.bind("alt-cmd-o", actions::projects::OpenRecent);
    k.bind("ctrl-r", actions::projects::OpenRecent);
    k.bind("cmd-ctrl-b", actions::git::Branch);
    k.bind("cmd-ctrl-w", actions::git::Worktree);
    k.bind("cmd-s", actions::workspace::Save::default());
    k.bind("alt-shift-enter", actions::toast::RunAction);
    k.bind("cmd-shift-s", actions::workspace::SaveAs);
    k.bind("cmd-n", actions::workspace::NewWindow);
    k.bind("cmd-1", actions::mode::Editor);
    k.bind("cmd-2", actions::mode::GitHistory);
    k.bind("cmd-3", actions::mode::Terminal);
    k.bind("cmd-b", actions::workspace::CycleLeftDock);
    k.bind("cmd-r", actions::workspace::CycleRightDock);
    k.bind("cmd-j", actions::terminal_panel::ToggleShell);
    k.bind("ctrl-alt-0", actions::workspace::ResetActiveDockSize);
    k.bind("ctrl-alt--", actions::workspace::DecreaseActiveDockSize { px: 0 });
    k.bind("ctrl-alt-=", actions::workspace::IncreaseActiveDockSize { px: 0 });
    k.bind("ctrl-alt-)", actions::workspace::ResetOpenDocksSize);
    k.bind("ctrl-alt-_", actions::workspace::DecreaseOpenDocksSize { px: 0 });
    k.bind("ctrl-alt-+", actions::workspace::IncreaseOpenDocksSize { px: 0 });
    k.bind("cmd-shift-f", actions::pane::DeploySearch::default());
    k.bind("cmd-shift-h", actions::pane::DeploySearch { replace_enabled: true, ..Default::default() });
    k.bind("cmd-shift-t", actions::pane::ReopenClosedItem);
    k.bind("cmd-p", actions::finder::ToggleFinder);
    k.bind("cmd-shift-m", actions::diagnostics::Deploy);
    k.bind("cmd-w", actions::pane::CloseActiveItem { close_pinned: false, ..Default::default() });
    k.bind("ctrl-alt-w", actions::workspace::CloseActiveDock);

    k.group(Some("Workspace && !Terminal"));
    k.bind("cmd-t", actions::workspace::NewFile);

    k.group(Some("Editor"));
    k.bind("cmd-u", actions::editor::UndoSelection);
    k.bind("cmd-shift-u", actions::editor::ToggleCase);
    k.bind("f1", actions::rust::OpenDocs);
    k.bind("ctrl-j", actions::editor::JoinLines);
    k.bind("ctrl-alt-backspace", actions::editor::DeleteToPreviousSubwordStart);
    k.bind("ctrl-alt-h", actions::editor::DeleteToPreviousSubwordStart);
    k.bind("ctrl-alt-delete", actions::editor::DeleteToNextSubwordEnd);
    k.bind("ctrl-alt-d", actions::editor::DeleteToNextSubwordEnd);
    k.bind("ctrl-alt-left", actions::editor::MoveToPreviousSubwordStart);
    k.bind("ctrl-alt-b", actions::editor::MoveToPreviousSubwordStart);
    k.bind("ctrl-alt-right", actions::editor::MoveToNextSubwordEnd);
    k.bind("ctrl-alt-f", actions::editor::MoveToNextSubwordEnd);
    k.bind("ctrl-alt-shift-left", actions::editor::SelectToPreviousSubwordStart);
    k.bind("ctrl-alt-shift-b", actions::editor::SelectToPreviousSubwordStart);
    k.bind("ctrl-alt-shift-right", actions::editor::SelectToNextSubwordEnd);
    k.bind("ctrl-alt-shift-f", actions::editor::SelectToNextSubwordEnd);

    k.group(Some("Editor && renaming"));
    k.bind("enter", actions::editor::ConfirmRename);

    k.group(Some("Editor && showing_completions"));
    k.bind("enter", actions::editor::ConfirmCompletion::default());
    k.bind("shift-enter", actions::editor::ConfirmCompletionReplace);
    k.bind("tab", actions::editor::ComposeCompletion);

    k.group(Some("Editor && in_snippet && has_next_tabstop && !showing_completions"));
    k.bind("tab", actions::editor::NextSnippetTabstop);

    k.group(Some("Editor && in_snippet && has_previous_tabstop && !showing_completions"));
    k.bind("shift-tab", actions::editor::PreviousSnippetTabstop);

    k.group(Some("Editor && showing_code_actions"));
    k.bind("enter", actions::editor::ConfirmCodeAction::default());

    k.group(Some("Editor && (showing_code_actions || showing_completions)"));
    k.bind("up", actions::editor::ContextMenuPrevious);
    k.bind("ctrl-p", actions::editor::ContextMenuPrevious);
    k.bind("down", actions::editor::ContextMenuNext);
    k.bind("ctrl-n", actions::editor::ContextMenuNext);
    k.bind("pageup", actions::editor::ContextMenuFirst);
    k.bind("pagedown", actions::editor::ContextMenuLast);

    k.group(Some("Editor && mode == full"));
    k.bind("cmd-shift-e", actions::pane::RevealInProjectPanel);
    k.bind("cmd-f8", actions::editor::GoToHunk);
    k.bind("cmd-shift-f8", actions::editor::GoToPreviousHunk);

    k.group(Some("ProjectSearchBar && !in_replace"));
    k.bind("cmd-enter", actions::project_search::SearchInNew);

    k.group(Some("OutlinePanel && not_editing"));
    k.bind("escape", actions::menu::Cancel);
    k.bind("left", actions::outline_panel::CollapseSelectedEntry);
    k.bind("right", actions::outline_panel::ExpandSelectedEntry);
    k.bind("cmd-alt-c", actions::workspace::CopyPath);
    k.bind("alt-cmd-shift-c", actions::workspace::CopyRelativePath);
    k.bind("alt-cmd-r", actions::outline_panel::RevealInFileManager);
    k.bind("space", actions::outline_panel::OpenSelectedEntry);
    k.bind("shift-down", actions::menu::SelectNext);
    k.bind("shift-up", actions::menu::SelectPrevious);

    k.group(Some("ProjectPanel"));
    k.bind("left", actions::project_panel::CollapseSelectedEntry);
    k.bind("cmd-left", actions::project_panel::CollapseAllEntries);
    k.bind("right", actions::project_panel::ExpandSelectedEntry);
    k.bind("cmd-right", actions::project_panel::ExpandAllEntries);
    k.bind("cmd-d", actions::project_panel::Duplicate);
    k.bind("alt-cmd-n", actions::project_panel::NewDirectory);
    k.bind("cmd-x", actions::project_panel::Cut);
    k.bind("cmd-c", actions::project_panel::Copy);
    k.bind("cmd-v", actions::project_panel::Paste);
    k.bind("cmd-alt-c", actions::workspace::CopyPath);
    k.bind("alt-cmd-shift-c", actions::workspace::CopyRelativePath);
    k.bind("cmd-z", actions::project_panel::Undo);
    k.bind("cmd-shift-z", actions::project_panel::Redo);
    k.bind("enter", actions::project_panel::Rename);
    k.bind("f2", actions::project_panel::Rename);
    k.bind("backspace", actions::project_panel::Delete { skip_prompt: false });
    k.bind("delete", actions::project_panel::Delete { skip_prompt: false });
    k.bind("cmd-backspace", actions::project_panel::Delete { skip_prompt: true });
    k.bind("cmd-delete", actions::project_panel::Delete { skip_prompt: true });
    k.bind("alt-cmd-r", actions::project_panel::RevealInFileManager);
    k.bind("ctrl-shift-enter", actions::workspace::OpenWithSystem);
    k.bind("alt-d", actions::project_panel::CompareMarkedFiles);
    k.bind("cmd-alt-shift-f", actions::project_panel::NewSearchInDirectory);
    k.bind("shift-f10", actions::project_panel::OpenContextMenu);
    k.bind("shift-down", actions::menu::SelectNext);
    k.bind("shift-up", actions::menu::SelectPrevious);
    k.bind("escape", actions::menu::Cancel);

    k.group(Some("ProjectPanel && not_editing"));
    k.bind("space", actions::project_panel::Open);

    k.group(Some("GitPanel && ChangesList && !GitBranchSelector"));
    k.bind("shift-up", actions::menu::SelectPrevious);
    k.bind("shift-down", actions::menu::SelectNext);
    k.bind("enter", actions::menu::Confirm);
    k.bind("escape", actions::menu::Cancel);
    k.bind("up", actions::git_panel::PreviousEntry);
    k.bind("down", actions::git_panel::NextEntry);
    k.bind("cmd-up", actions::git_panel::FirstEntry);
    k.bind("cmd-down", actions::git_panel::LastEntry);
    k.bind("left", actions::git_panel::CollapseSelectedEntry);
    k.bind("right", actions::git_panel::ExpandSelectedEntry);
    k.bind("cmd-alt-y", actions::git::ToggleStaged);
    k.bind("space", actions::git::ToggleStaged);
    k.bind("shift-space", actions::git::StageRange);
    k.bind("cmd-y", actions::git::StageFile);
    k.bind("cmd-shift-y", actions::git::UnstageFile);
    k.bind("cmd-alt-c", actions::workspace::CopyPath);
    k.bind("alt-cmd-shift-c", actions::workspace::CopyRelativePath);
    k.bind("cmd-shift-e", actions::pane::RevealInProjectPanel);
    k.bind("alt-down", actions::git_panel::FocusEditor);
    k.bind("tab", actions::git_panel::FocusEditor);
    k.bind("shift-tab", actions::git_panel::FocusEditor);
    k.bind("backspace", actions::git::RestoreFile { skip_prompt: false });
    k.bind("delete", actions::git::RestoreFile { skip_prompt: false });
    k.bind("cmd-backspace", actions::git::RestoreFile { skip_prompt: true });
    k.bind("cmd-delete", actions::git::RestoreFile { skip_prompt: true });

    k.group(Some("GitPanel && CommitEditor"));
    k.bind("escape", actions::git::Cancel);

    k.group(Some("GitDiff > Editor"));
    k.bind("cmd-enter", actions::git::Commit);
    k.bind("cmd-shift-enter", actions::git::Amend);
    k.bind("cmd-ctrl-y", actions::git::StageAll);
    k.bind("cmd-ctrl-shift-y", actions::git::UnstageAll);
    k.bind("cmd-alt-z", actions::git::RestoreAndNext);

    k.group(Some("CommitEditor > Editor && !showing_code_actions && !showing_completions"));
    k.bind("enter", actions::editor::Newline);

    k.group(Some("CommitEditor > Editor"));
    k.bind("cmd-enter", actions::git::Commit);
    k.bind("cmd-shift-enter", actions::git::Amend);
    k.bind("tab", actions::git_panel::FocusChanges);
    k.bind("shift-tab", actions::git_panel::FocusChanges);
    k.bind("alt-up", actions::git_panel::FocusChanges);
    k.bind("alt-shift-escape", actions::git::ToggleFillCommitEditor);

    k.group(Some("GitPanel"));
    k.bind("cmd-ctrl-y", actions::git::StageAll);
    k.bind("cmd-ctrl-shift-y", actions::git::UnstageAll);
    k.bind("cmd-enter", actions::git::Commit);
    k.bind("cmd-shift-enter", actions::git::Amend);

    k.group(Some("GitCommit > Editor && mode == auto_height && !showing_code_actions && !showing_completions"));
    k.bind("enter", actions::editor::Newline);

    k.group(Some("GitCommit > Editor && mode == auto_height"));
    k.bind("escape", actions::menu::Cancel);
    k.bind("cmd-enter", actions::git::Commit);
    k.bind("cmd-shift-enter", actions::git::Amend);

    k.group(Some("Picker > Editor"));
    k.bind("escape", actions::menu::Cancel);
    k.bind("up", actions::menu::SelectPrevious);
    k.bind("down", actions::menu::SelectNext);
    k.bind("tab", actions::picker::ConfirmCompletion);
    k.bind("alt-enter", actions::picker::ConfirmInput { secondary: false });
    k.bind("cmd-alt-enter", actions::picker::ConfirmInput { secondary: true });

    k.group(Some("Finder || (Finder > Picker > Editor)"));
    k.bind("cmd-shift-i", actions::search::ToggleIncludeIgnored);

    k.group(Some("RecentProjects || (RecentProjects > Picker > Editor)"));
    k.bind("cmd-shift-a", actions::workspace::AddFolderToProject);
    k.bind("shift-backspace", actions::recent_projects::RemoveSelected);
    k.bind("cmd-shift-enter", actions::recent_projects::AddToWorkspace);

    k.group(Some("StashList || (StashList > Picker > Editor)"));
    k.bind("ctrl-shift-backspace", actions::stash_picker::DropStashItem);
    k.bind("ctrl-shift-v", actions::stash_picker::ShowStashItem);

    k.group(Some("Terminal"));
    k.bind("shift-enter", actions::terminal::SendText("\x1b\r".into()));
    k.bind("ctrl-cmd-space", actions::terminal::ShowCharacterPalette);
    k.bind("cmd-c", actions::terminal::Copy);
    k.bind("cmd-v", actions::terminal::Paste);
    k.bind("ctrl-cmd-v", actions::terminal::PasteText);
    k.bind("cmd-f", actions::buffer_search::Deploy::default());
    k.bind("cmd-a", actions::editor::SelectAll);
    k.bind("cmd-k", actions::terminal::Clear);
    k.bind("cmd-t", actions::workspace::NewTerminal);
    k.bind("cmd-backspace", actions::terminal::SendKeystroke("ctrl-u".into()));
    k.bind("alt-delete", actions::terminal::SendText("\x1bd".into()));
    k.bind("cmd-delete", actions::terminal::SendKeystroke("ctrl-k".into()));
    k.bind("cmd-right", actions::terminal::SendKeystroke("ctrl-e".into()));
    k.bind("cmd-left", actions::terminal::SendKeystroke("ctrl-a".into()));
    k.bind("alt-left", actions::terminal::SendText("\x1bb".into()));
    k.bind("alt-right", actions::terminal::SendText("\x1bf".into()));
    k.bind("alt-b", actions::terminal::SendText("\x1bb".into()));
    k.bind("alt-f", actions::terminal::SendText("\x1bf".into()));
    k.bind("ctrl-delete", actions::terminal::SendText("\x1b[3;5~".into()));
    k.bind("up", actions::terminal::SendKeystroke("up".into()));
    k.bind("pageup", actions::terminal::SendKeystroke("pageup".into()));
    k.bind("down", actions::terminal::SendKeystroke("down".into()));
    k.bind("pagedown", actions::terminal::SendKeystroke("pagedown".into()));
    k.bind("escape", actions::terminal::SendKeystroke("escape".into()));
    k.bind("enter", actions::terminal::SendKeystroke("enter".into()));
    k.bind("ctrl-c", actions::terminal::SendKeystroke("ctrl-c".into()));
    k.bind("ctrl-r", actions::terminal::SendKeystroke("ctrl-r".into()));
    k.bind("ctrl-backspace", actions::terminal::SendKeystroke("ctrl-w".into()));
    k.bind("shift-pageup", actions::terminal::ScrollPageUp);
    k.bind("cmd-up", actions::terminal::ScrollPageUp);
    k.bind("shift-pagedown", actions::terminal::ScrollPageDown);
    k.bind("cmd-down", actions::terminal::ScrollPageDown);
    k.bind("shift-up", actions::terminal::ScrollLineUp);
    k.bind("shift-down", actions::terminal::ScrollLineDown);
    k.bind("shift-home", actions::terminal::ScrollToTop);
    k.bind("cmd-home", actions::terminal::ScrollToTop);
    k.bind("shift-end", actions::terminal::ScrollToBottom);
    k.bind("cmd-end", actions::terminal::ScrollToBottom);
    k.bind("ctrl-shift-space", actions::terminal::ToggleViMode);
    k.bind("ctrl-alt-up", actions::pane::SplitUp);
    k.bind("ctrl-alt-down", actions::pane::SplitDown);
    k.bind("ctrl-alt-left", actions::pane::SplitLeft);
    k.bind("ctrl-alt-right", actions::pane::SplitRight);
    k.bind("cmd-d", actions::pane::SplitRight);
    k.bind("cmd-shift-d", actions::pane::SplitDown);
    k.bind("cmd-alt-r", actions::terminal::RerunTask);

    k.group(Some("ConfigureContextServerModal > Editor"));
    k.bind("escape", actions::menu::Cancel);
    k.bind("enter", actions::editor::Newline);
    k.bind("cmd-enter", actions::menu::Confirm);

    k.group(Some("MarkdownPreview"));
    k.bind("pageup", actions::markdown::ScrollPageUp);
    k.bind("pagedown", actions::markdown::ScrollPageDown);
    k.bind("up", actions::markdown::ScrollUp);
    k.bind("down", actions::markdown::ScrollDown);
    k.bind("alt-up", actions::markdown::ScrollUpByItem);
    k.bind("alt-down", actions::markdown::ScrollDownByItem);
    k.bind("cmd-up", actions::markdown::ScrollToTop);
    k.bind("cmd-down", actions::markdown::ScrollToBottom);
    k.bind("cmd-shift-v", actions::markdown::CloseAndReturnToEditor);
    k.bind("cmd-f", actions::buffer_search::Deploy::default());

    k.group(Some("InvalidBuffer"));
    k.bind("ctrl-shift-enter", actions::workspace::OpenWithSystem);

    k.group(Some("StashDiff > Editor"));
    k.bind("ctrl-space", actions::git::ApplyCurrentStash);
    k.bind("ctrl-shift-space", actions::git::PopCurrentStash);
    k.bind("ctrl-shift-backspace", actions::git::DropCurrentStash);

    k.group(Some("GitBranchSelector || (GitBranchSelector > Picker > Editor)"));
    k.bind("cmd-shift-backspace", actions::branch_picker::DeleteBranch);
    k.bind("cmd-alt-shift-backspace", actions::branch_picker::ForceDeleteBranch);
    k.bind("cmd-shift-i", actions::branch_picker::CycleBranchFilter);
    k.bind("cmd-k", actions::branch_picker::ToggleFilterMenu);

    k.group(Some("ImageViewer"));
    k.bind("cmd-shift-0", actions::ed::FitToView);

    k.group(Some("WorktreePicker || (WorktreePicker > Picker > Editor)"));
    k.bind("cmd-shift-backspace", actions::worktree_picker::DeleteWorktree);
    k.bind("cmd-alt-shift-backspace", actions::worktree_picker::ForceDeleteWorktree);

    k.group(Some("CommitDetails"));
    k.bind("left", actions::git_panel::CollapseSelectedEntry);
    k.bind("right", actions::git_panel::ExpandSelectedEntry);
    k.bind("tab", actions::menu::Cancel);
    k.bind("shift-tab", actions::menu::Cancel);
    k.bind("cmd-alt-c", actions::workspace::CopyPath);
    k.bind("alt-cmd-shift-c", actions::workspace::CopyRelativePath);
    k.bind("cmd-shift-e", actions::pane::RevealInProjectPanel);

    k.group(Some("GitGraph"));
    k.bind("tab", actions::git_graph::FocusNextTabStop);
    k.bind("shift-tab", actions::git_graph::FocusPreviousTabStop);
    k.bind("cmd-f", actions::buffer_search::Deploy::default());
    k.bind("cmd-r", actions::git_graph::Refresh);
    k.bind("shift-up", actions::git_graph::ExtendSelectionUp);
    k.bind("shift-down", actions::git_graph::ExtendSelectionDown);

    k.group(Some("GitGraphSearchBar > Editor"));
    k.bind("tab", actions::git_graph::FocusNextTabStop);
    k.bind("shift-tab", actions::git_graph::FocusPreviousTabStop);
    k.bind("shift-enter", actions::search::SelectPreviousMatch);

    k.group(Some("Picker > Editor"));
    k.bind("cmd-shift-s", actions::picker::ToggleMultiSelect);

    k.group(Some("Finder || (Finder > Picker > Editor) || (Finder > Picker > menu)"));
    k.bind("tab", actions::finder::NextScope);
    k.bind("shift-tab", actions::finder::PreviousScope);

    k.group(Some("TextFinder || (TextFinder > Picker > Editor) || (TextFinder > Picker > menu)"));
    k.bind("alt-cmd-f", actions::text_finder::ToProjectSearch);
    k.bind("tab", actions::picker::MultiSelectNext);
    k.bind("alt-cmd-[", actions::text_finder::Fold);
    k.bind("alt-cmd-]", actions::text_finder::Unfold);
    k.bind("cmd-shift-enter", actions::text_finder::ToggleFoldAll);
    k.bind("cmd-j", actions::pane::SplitDown);
    k.bind("cmd-k", actions::pane::SplitUp);
    k.bind("cmd-h", actions::pane::SplitLeft);
    k.bind("cmd-l", actions::pane::SplitRight);
    k.bindings
}

#[cfg(test)]
mod tests {
    use gpui::KeyBinding;
    use rustc_hash::FxHashMap;

    use super::keymap;

    fn keystrokes(binding: &KeyBinding) -> String {
        let unparse = |keystroke: &gpui::KeybindingKeystroke| {
            let modifiers = keystroke.modifiers();
            let prefixes = [
                (modifiers.function, "fn-"),
                (modifiers.control, "ctrl-"),
                (modifiers.alt, "alt-"),
                (modifiers.platform, "cmd-"),
                (modifiers.shift, "shift-"),
            ];
            prefixes.iter().filter(|(on, _)| *on).map(|(_, prefix)| *prefix).collect::<String>() + keystroke.key()
        };
        binding.keystrokes().iter().map(unparse).collect::<Vec<_>>().join(" ")
    }

    fn context(binding: &KeyBinding) -> Option<String> {
        binding.predicate().map(|predicate| predicate.to_string())
    }

    #[test]
    fn bindings_carry_their_action_input() {
        let keymap = keymap();
        let action = |context_name: &str, keys: &str| {
            keymap
                .iter()
                .find(|binding| context(binding).as_deref() == Some(context_name) && keystrokes(binding) == keys)
                .unwrap_or_else(|| panic!("{context_name} binds {keys}"))
                .action()
        };
        assert!(action("Terminal", "ctrl-c").partial_eq(&actions::terminal::SendKeystroke("ctrl-c".into())));
        assert!(action("Pane", "ctrl-1").partial_eq(&actions::pane::ActivateItem(0)));
        assert!(action("Pane", "ctrl-9").partial_eq(&actions::pane::ActivateItem(8)));
    }

    #[test]
    fn each_key_is_bound_once_per_context() {
        let mut seen = FxHashMap::default();
        for binding in keymap() {
            let key = (context(&binding), keystrokes(&binding));
            if let Some(previous) = seen.insert(key.clone(), binding.action().name()) {
                panic!("{key:?} bound to both {previous} and {}", binding.action().name());
            }
        }
    }

    #[test]
    fn new_tab_and_new_window_bindings() {
        let keymap = keymap();
        for (keys, expected) in [
            ("cmd-n", vec![(Some("Workspace"), "workspace::NewWindow")]),
            (
                "cmd-t",
                vec![
                    (Some("Workspace && !Terminal"), "workspace::NewFile"),
                    (Some("Terminal"), "workspace::NewTerminal"),
                ],
            ),
            ("cmd-shift-n", vec![]),
        ] {
            let bound: Vec<_> = keymap
                .iter()
                .filter(|binding| keystrokes(binding) == keys)
                .map(|binding| (context(binding), binding.action().name()))
                .collect();
            let expected: Vec<_> =
                expected.into_iter().map(|(context, action)| (context.map(str::to_owned), action)).collect();
            assert_eq!(bound, expected, "{keys}");
        }
    }

    #[test]
    fn expand_excerpts_is_multibuffer_only() {
        let keymap = keymap();
        let contexts: Vec<_> = keymap
            .iter()
            .filter(|binding| binding.action().name() == "editor::ExpandExcerpts")
            .filter_map(context)
            .collect();
        assert_eq!(contexts, ["Editor && multibuffer"]);
    }

    #[test]
    fn terminal_split_down_binding() {
        let keymap = keymap();
        let split_down = keymap
            .iter()
            .find(|binding| context(binding).as_deref() == Some("Terminal") && keystrokes(binding) == "cmd-shift-d")
            .expect("terminal binds cmd-shift-d");
        assert_eq!(split_down.action().name(), "pane::SplitDown");
    }

    #[test]
    fn nav_history_has_one_binding_per_direction() {
        let keymap = keymap();
        for (action, expected) in [("workspace::GoBack", "cmd-["), ("workspace::GoForward", "cmd-]")] {
            let bound: Vec<_> =
                keymap.iter().filter(|binding| binding.action().name() == action).map(keystrokes).collect();
            assert_eq!(bound, [expected], "{action}");
        }
    }

    #[test]
    fn commit_editor_enter_yields_to_menus() {
        let keymap = keymap();
        let newlines: Vec<_> = keymap
            .iter()
            .filter(|binding| keystrokes(binding) == "enter" && binding.action().name() == "editor::Newline")
            .filter_map(context)
            .filter(|context| context.contains("CommitEditor") || context.contains("GitCommit"))
            .collect();
        assert_eq!(newlines.len(), 2);
        for context in newlines {
            assert!(context.contains("!showing_code_actions") && context.contains("!showing_completions"), "{context}");
        }
    }

    #[test]
    fn search_bar_tab_cycles_fields() {
        let keymap = keymap();
        for bar in ["BufferSearchBar > Editor", "ProjectSearchBar > Editor"] {
            for (keys, action) in [("tab", "search::FocusNextField"), ("shift-tab", "search::FocusPreviousField")] {
                let bound: Vec<_> = keymap
                    .iter()
                    .filter(|binding| context(binding).as_deref() == Some(bar) && keystrokes(binding) == keys)
                    .map(|binding| binding.action().name())
                    .collect();
                assert_eq!(bound, [action], "{bar} {keys}");
            }
        }
    }

    #[test]
    fn personal_bindings_live_in_their_context_groups() {
        let keymap = keymap();
        for (context_name, keys, action) in [
            (Some("Editor"), "cmd-shift-u", "editor::ToggleCase"),
            (Some("Editor"), "f1", "rust::OpenDocs"),
            (Some("Terminal"), "shift-enter", "terminal::SendText"),
        ] {
            let bound: Vec<_> = keymap
                .iter()
                .filter(|binding| context(binding).as_deref() == context_name && keystrokes(binding) == keys)
                .map(|binding| binding.action().name())
                .collect();
            assert_eq!(bound, [action], "{keys}");
        }
    }
}
