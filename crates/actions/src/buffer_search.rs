gpui::actions!(
    buffer_search,
    [
        /// Deploys the search and replace interface.
        pub DeployReplace,
        /// Dismisses the search bar.
        pub Dismiss,
        /// Focuses back on the editor.
        pub FocusEditor,
        /// Sets the search query from the selection or word under cursor.
        pub UseSelectionForFind,
    ]
    with_fields [
        Deploy,
    ]
);

/// Opens the buffer search interface with the specified configuration.
#[derive(PartialEq, Eq, Clone)]
pub struct Deploy {
    pub focus: bool,
    pub replace_enabled: bool,
}

impl Default for Deploy {
    fn default() -> Deploy {
        Deploy::find()
    }
}

impl Deploy {
    pub const fn find() -> Self {
        Self { focus: true, replace_enabled: false }
    }

    pub const fn replace() -> Self {
        Self { focus: true, replace_enabled: true }
    }
}
