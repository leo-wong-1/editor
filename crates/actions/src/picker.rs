gpui::actions!(
    picker,
    [
        /// Confirms the selected completion in the picker.
        pub ConfirmCompletion,
        /// Toggles multi-select mode, in which clicking items adds them to
        /// the selection instead of opening them
        pub ToggleMultiSelect,
        /// Toggles the current item in the multi-selection and advances to the
        /// next, starting multi-select mode if needed.
        pub MultiSelectNext,
    ]
    no_build [
        ConfirmInput,
    ]
);

/// Acts on the editor's input literally instead of selecting the active entry.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ConfirmInput {
    pub secondary: bool,
}
