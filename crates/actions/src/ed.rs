gpui::actions!(
    ed,
    [
        /// Quits the application.
        pub Quit,
        /// Shows information about ed.
        pub About,
        /// Decreases the font size in the editor buffer.
        pub DecreaseBufferFontSize,
        /// Increases the font size in the editor buffer.
        pub IncreaseBufferFontSize,
        /// Resets the buffer font size to the default value.
        pub ResetBufferFontSize,
        /// Decreases the font size of the user interface.
        pub DecreaseUiFontSize,
        /// Increases the font size of the user interface.
        pub IncreaseUiFontSize,
        /// Resets the UI font size to the default value.
        pub ResetUiFontSize,
        /// Resets all zoom levels (UI and buffer font sizes) to their default values.
        pub ResetAllZoom,
        /// Scales the focused image down to fit its pane.
        pub FitToView,
        /// Hides the application window.
        pub Hide,
        /// Hides all other application windows.
        pub HideOthers,
        /// Minimizes the current window.
        pub Minimize,
        /// Shows all hidden windows.
        pub ShowAll,
        /// Toggles fullscreen mode.
        pub ToggleFullScreen,
        /// Zooms the window.
        pub Zoom,
        /// Opens the ed log file.
        pub OpenLog,
    ]
);
