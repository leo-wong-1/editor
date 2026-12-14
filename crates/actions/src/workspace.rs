use std::path::PathBuf;

use crate::pane::SaveIntent;
use crate::pane::SplitDirection;

gpui::actions!(
    workspace,
    [
        pub CopyPath,
        pub CopyRelativePath,
        /// Opens the selected file with the system's default application.
        pub OpenWithSystem,
        /// Activates the next pane in the workspace.
        pub ActivateNextPane,
        /// Activates the previous pane in the workspace.
        pub ActivatePreviousPane,
        /// Activates the last pane in the workspace.
        pub ActivateLastPane,
        /// Cycles through open regions (editor, panels, status bar); a screen-reader-friendly way
        /// to navigate.
        pub FocusNextPart,
        /// Moves focus to the previous major region of the window. See
        /// [`FocusNextPart`].
        pub FocusPreviousPart,
        /// Switches to the next window.
        pub ActivateNextWindow,
        /// Switches to the previous window.
        pub ActivatePreviousWindow,
        /// Adds a folder to the current project.
        pub AddFolderToProject,
        /// Clears all notifications.
        pub ClearAllNotifications,
        /// Rotates the left dock through its panels, then closes it.
        pub CycleLeftDock,
        /// Rotates the right dock through its panels, then closes it.
        pub CycleRightDock,
        /// Clears back/forward history, recently opened files and recently closed tabs; irreversible.
        pub ClearNavigationHistory,
        /// Closes the active dock.
        pub CloseActiveDock,
        /// Closes all docks.
        pub CloseAllDocks,
        /// Closes the current window.
        pub CloseWindow,
        /// Closes the current project.
        pub CloseProject,
        /// Navigates back in the workspace's shared history.
        pub GoBack,
        /// Navigates forward in the workspace's shared history.
        pub GoForward,
        /// Creates a new file.
        pub NewFile,
        /// Creates a new file in a vertical split.
        pub NewFileSplitVertical,
        /// Creates a new file in a horizontal split.
        pub NewFileSplitHorizontal,
        /// Opens a new search.
        pub NewSearch,
        /// Opens a new window.
        pub NewWindow,
        /// Opens multiple files.
        pub OpenFiles,
        /// Opens the current location in terminal.
        pub OpenInTerminal,
        /// Rescans all project files and reloads git state, for changes the file
        /// watcher missed (e.g. made by the host of a VM-mounted folder).
        pub ReloadProjectFiles,
        /// Reopens the most recently dismissed picker in the current window.
        pub ReopenLastPicker,
        /// Resets the active dock to its default size.
        pub ResetActiveDockSize,
        /// Resets all open docks to their default sizes.
        pub ResetOpenDocksSize,
        /// Resets all panes in the center group to equal sizes, preserving the split layout.
        pub ResetPaneSizes,
        /// Formats and saves the current file, regardless of the format_on_save setting.
        pub FormatAndSave,
        /// Saves the current file with a new name.
        pub SaveAs,
        /// Saves without formatting.
        pub SaveWithoutFormat,
        /// Suppresses the current notification.
        pub SuppressNotification,
        /// Toggles the bottom dock.
        pub ToggleBottomDock,
        /// Toggles the left dock.
        pub ToggleLeftDock,
        /// Toggles the right dock.
        pub ToggleRightDock,
        /// Toggles zoom on the active pane.
        pub ToggleZoom,
        /// Zooms in on the active pane.
        pub ZoomIn,
        /// Zooms out of the active pane.
        pub ZoomOut,
        /// Moves Focus to the central panes in the workspace.
        pub FocusCenterPane,
        /// Opens a new terminal.
        pub NewTerminal,
        /// Activates the pane to the left.
        pub ActivatePaneLeft,
        /// Activates the pane to the right.
        pub ActivatePaneRight,
        /// Activates the pane above.
        pub ActivatePaneUp,
        /// Activates the pane below.
        pub ActivatePaneDown,
        /// Move the current pane to be at the far left.
        pub MovePaneLeft,
        /// Move the current pane to be at the far right.
        pub MovePaneRight,
        /// Move the current pane to be at the very top.
        pub MovePaneUp,
        /// Move the current pane to be at the very bottom.
        pub MovePaneDown,
        /// Moves the active item to the pane on the left, if there is one.
        pub MoveItemToPaneLeft,
        /// Moves the active item to the pane on the right, if there is one.
        pub MoveItemToPaneRight,
        /// Moves the active item to the pane above, if there is one.
        pub MoveItemToPaneUp,
        /// Moves the active item to the pane below, if there is one.
        pub MoveItemToPaneDown,
        ///  Closes all items and panes in the workspace.
        pub CloseAllItemsAndPanes,
        /// Closes all inactive tabs and panes in the workspace.
        pub CloseInactiveTabsAndPanes,
        /// Closes the active item across all panes.
        pub CloseItemInAllPanes,
    ]
    with_fields [
        Open,
        SaveAll,
        Save,
        IncreaseActiveDockSize,
        DecreaseActiveDockSize,
        IncreaseOpenDocksSize,
        DecreaseOpenDocksSize,
    ]
    no_build [
        ActivatePane,
        NewFileSplit,
        SendKeystrokes,
        OpenTerminal,
    ]
);

/// Opens a file or directory.
#[derive(Clone, PartialEq, Eq)]
pub struct Open {
    /// When true, opens in a new window. When false, replaces the current
    /// window's workspace. When omitted, uses `default_open_behavior`.
    pub create_new_window: Option<bool>,
}

impl Open {
    pub const DEFAULT: Self = Self { create_new_window: None };
}

impl Default for Open {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// Activates a specific pane by its index.
#[derive(Clone, PartialEq, Eq)]
pub struct ActivatePane(pub usize);

/// Creates a new file in a split of the desired direction.
#[derive(Clone, PartialEq, Eq)]
pub struct NewFileSplit(pub SplitDirection);

/// Saves all open files in the workspace.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct SaveAll {
    pub intent: Option<SaveIntent>,
}

/// Saves the current file with the specified options.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Save {
    pub intent: Option<SaveIntent>,
}

/// Sends a sequence of keystrokes to the active element.
#[derive(Clone, PartialEq, Eq)]
pub struct SendKeystrokes(pub String);

/// Increases size of a currently focused dock by a given amount of pixels.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct IncreaseActiveDockSize {
    /// For 0px parameter, uses UI font size value.
    pub px: u32,
}

/// Decreases size of a currently focused dock by a given amount of pixels.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct DecreaseActiveDockSize {
    /// For 0px parameter, uses UI font size value.
    pub px: u32,
}

/// Increases size of all currently visible docks uniformly, by a given amount of pixels.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct IncreaseOpenDocksSize {
    /// For 0px parameter, uses UI font size value.
    pub px: u32,
}

/// Decreases size of all currently visible docks uniformly, by a given amount of pixels.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct DecreaseOpenDocksSize {
    /// For 0px parameter, uses UI font size value.
    pub px: u32,
}

/// Opens a new terminal with the specified working directory.
#[derive(Default, Clone, PartialEq, Eq)]
pub struct OpenTerminal {
    pub working_directory: PathBuf,
}

#[cfg(test)]
mod tests {
    use super::Open;
    use super::SendKeystrokes;

    #[test]
    fn open_default_matches_const() {
        assert!(Open::default() == Open::DEFAULT);
        assert_eq!(Open::DEFAULT.create_new_window, None);
    }

    #[test]
    fn send_keystrokes_exposes_its_text() {
        assert_eq!(SendKeystrokes("cmd-s".to_owned()).0, "cmd-s");
    }
}
