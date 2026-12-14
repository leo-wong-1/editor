gpui::actions!(
    terminal,
    [
        /// Clears the terminal screen.
        pub Clear,
        /// Copies selected text to the clipboard.
        pub Copy,
        /// Pastes from the clipboard.
        pub Paste,
        /// Pastes the text from the clipboard.
        pub PasteText,
        /// Shows the character palette for special characters.
        pub ShowCharacterPalette,
        /// Scrolls up by one line.
        pub ScrollLineUp,
        /// Scrolls down by one line.
        pub ScrollLineDown,
        /// Scrolls up by one page.
        pub ScrollPageUp,
        /// Scrolls down by one page.
        pub ScrollPageDown,
        /// Scrolls to the top of the terminal buffer.
        pub ScrollToTop,
        /// Scrolls to the bottom of the terminal buffer.
        pub ScrollToBottom,
        /// Toggles vi mode in the terminal.
        pub ToggleViMode,
        /// Reruns this terminal's task in place.
        pub RerunTask,
        /// Renames the terminal tab.
        pub RenameTerminal,
    ]
    no_build [
        SendText,
        SendKeystroke,
    ]
);

/// Sends the specified text directly to the terminal.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SendText(pub String);

/// Sends a keystroke sequence to the terminal.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SendKeystroke(pub String);
