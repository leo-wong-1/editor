use std::fmt;
use std::fmt::Display;
use std::fmt::Formatter;

use gpui::Axis;

gpui::actions!(
    pane,
    [
        /// Activates the last item in the pane.
        pub ActivateLastItem,
        /// Switches to the alternate file.
        pub AlternateFile,
        /// Navigates back in the tag stack.
        pub GoToOlderTag,
        /// Navigates forward in the tag stack.
        pub GoToNewerTag,
        /// Joins this pane into the next pane.
        pub JoinIntoNext,
        /// Joins all panes into one.
        pub JoinAll,
        /// Reopens the most recently closed item.
        pub ReopenClosedItem,
        /// Swaps the current item with the one to the left.
        pub SwapItemLeft,
        /// Swaps the current item with the one to the right.
        pub SwapItemRight,
        /// Toggles preview mode for the current tab.
        pub TogglePreviewTab,
        /// Toggles pin status for the current tab.
        pub TogglePinTab,
        /// Unpins all tabs in the pane.
        pub UnpinAllTabs,
        /// Reveals the current item in the project panel.
        pub RevealInProjectPanel,
        /// Splits the pane to the left.
        pub SplitLeft,
        /// Splits the pane to the right.
        pub SplitRight,
        /// Splits the pane upward.
        pub SplitUp,
        /// Splits the pane downward.
        pub SplitDown,
        /// Activates the previous item in the pane.
        pub ActivatePreviousItem,
        /// Activates the next item in the pane.
        pub ActivateNextItem,
    ]
    with_fields [
        CloseActiveItem,
        CloseOtherItems,
        CloseMultibufferItems,
        CloseAllItems,
        DeploySearch,
    ]
    no_build [
        ActivateItem,
    ]
);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SaveIntent {
    /// write all files (even if unchanged)
    /// prompt before overwriting on-disk changes.
    Save,
    /// same as Save, but always formats regardless of the format_on_save setting.
    FormatAndSave,
    /// same as Save, but without auto formatting.
    SaveWithoutFormat,
    /// write any files that have local changes
    /// prompt before overwriting on-disk changes.
    SaveAll,
    /// always prompt for a new path.
    SaveAs,
    /// prompt "you have unsaved changes" before writing.
    Close,
    /// write all dirty files, don't prompt on conflict.
    Overwrite,
    /// skip all save-related behavior.
    Skip,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum SplitMode {
    /// Move the active tab into a new pane. A lone tab stays and an empty pane
    /// opens on the other side; terminals open a new shell beside it instead.
    #[default]
    MovePane,
    /// Open an empty pane; terminals open a new shell in the active one's folder.
    EmptyPane,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitDirection {
    Up,
    Down,
    Left,
    Right,
}

impl Display for SplitDirection {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            SplitDirection::Up => write!(f, "up"),
            SplitDirection::Down => write!(f, "down"),
            SplitDirection::Left => write!(f, "left"),
            SplitDirection::Right => write!(f, "right"),
        }
    }
}

impl SplitDirection {
    pub const fn axis(self) -> Axis {
        match self {
            Self::Up | Self::Down => Axis::Vertical,
            Self::Left | Self::Right => Axis::Horizontal,
        }
    }

    pub const fn increasing(self) -> bool {
        match self {
            Self::Left | Self::Up => false,
            Self::Down | Self::Right => true,
        }
    }

    pub const fn opposite(self) -> SplitDirection {
        match self {
            Self::Down => Self::Up,
            Self::Up => Self::Down,
            Self::Left => Self::Right,
            Self::Right => Self::Left,
        }
    }
}

/// Activates a specific item in the pane by its index.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ActivateItem(pub usize);

/// Closes the currently active item in the pane.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct CloseActiveItem {
    pub save_intent: Option<SaveIntent>,
    pub close_pinned: bool,
}

/// Closes all inactive items in the pane.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct CloseOtherItems {
    pub save_intent: Option<SaveIntent>,
    pub close_pinned: bool,
}

/// Closes all multibuffers in the pane.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct CloseMultibufferItems {
    pub save_intent: Option<SaveIntent>,
    pub close_pinned: bool,
}

/// Closes all items in the pane.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct CloseAllItems {
    pub save_intent: Option<SaveIntent>,
    pub close_pinned: bool,
}

/// Opens the search interface with the specified configuration.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct DeploySearch {
    pub replace_enabled: bool,
    pub included_files: Option<String>,
    pub excluded_files: Option<String>,
    pub query: Option<String>,
    pub regex: Option<bool>,
    pub case_sensitive: Option<bool>,
    pub whole_word: Option<bool>,
    pub include_ignored: Option<bool>,
}

#[cfg(test)]
mod tests {
    use gpui::Axis;

    use super::SplitDirection;

    #[test]
    fn split_direction_axis_and_order() {
        assert_eq!(SplitDirection::Up.axis(), Axis::Vertical);
        assert_eq!(SplitDirection::Left.axis(), Axis::Horizontal);
        assert!(SplitDirection::Down.increasing());
        assert!(SplitDirection::Right.increasing());
        assert!(!SplitDirection::Up.increasing());
        assert!(!SplitDirection::Left.increasing());
    }

    #[test]
    fn split_direction_opposite_round_trips() {
        for direction in [SplitDirection::Up, SplitDirection::Down, SplitDirection::Left, SplitDirection::Right] {
            assert_ne!(direction.opposite(), direction);
            assert_eq!(direction.opposite().opposite(), direction);
            assert_eq!(direction.opposite().axis(), direction.axis());
        }
    }

    #[test]
    fn split_direction_displays_lowercase() {
        assert_eq!(SplitDirection::Up.to_string(), "up");
        assert_eq!(SplitDirection::Right.to_string(), "right");
    }
}
