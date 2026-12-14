gpui::actions!(
    rust,
    [
        // Handled by rust-analyzer, so only available in Rust buffers.
        /// Expands macros recursively at cursor position.
        pub ExpandMacroRecursively,
        /// Goes to the tests that exercise the item at cursor position.
        pub GoToRelatedTests,
        /// Opens the documentation of the symbol at cursor position.
        pub OpenDocs,
        /// Shows the HIR of the function at cursor position.
        pub ViewHir,
        /// Shows the size, alignment and field offsets of the type at cursor position.
        pub ViewMemoryLayout,
        /// Shows the MIR of the function at cursor position.
        pub ViewMir,
    ]
);
