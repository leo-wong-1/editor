gpui::actions!(
    terminal_panel,
    [
        /// Toggles the terminal panel.
        pub Toggle,
        /// Toggles focus on the terminal panel.
        pub ToggleFocus,
        /// Shows a shell (not task output), opening one if there is none, or hides
        /// the panel when a shell is already shown.
        pub ToggleShell,
    ]
);
