gpui::actions!(
    markdown,
    [
        /// Toggles a block quote (`> `) prefix on the selected lines (or the
        /// current line) while in Markdown files.
        pub ToggleBlockQuote,
        /// Copies the selected text to the clipboard.
        pub Copy,
        /// Copies the selected text as markdown to the clipboard.
        pub CopyAsMarkdown,
        /// Scrolls up by one page in the markdown preview.
        pub ScrollPageUp,
        /// Scrolls down by one page in the markdown preview.
        pub ScrollPageDown,
        /// Scrolls up by approximately one visual line.
        pub ScrollUp,
        /// Scrolls down by approximately one visual line.
        pub ScrollDown,
        /// Scrolls up by one markdown element in the markdown preview
        pub ScrollUpByItem,
        /// Scrolls down by one markdown element in the markdown preview
        pub ScrollDownByItem,
        /// Scrolls to the top of the markdown preview.
        pub ScrollToTop,
        /// Scrolls to the bottom of the markdown preview.
        pub ScrollToBottom,
        /// Closes the markdown preview and returns focus to the source editor.
        pub CloseAndReturnToEditor,
    ]
);
