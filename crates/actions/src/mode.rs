gpui::actions!(
    mode,
    [
        /// Switches the window to Editor mode.
        pub Editor,
        /// Keeps the active history tab if it belongs to the active repository, otherwise shows
        /// the repository's graph.
        pub GitHistory,
        /// Switches the window to Terminal mode, starting a shell (or the
        /// saved layout) when it has no terminals yet.
        pub Terminal,
    ]
);
