gpui::actions!(
    menu,
    [
        /// Cancels the current menu operation.
        pub Cancel,
        /// Confirms the selected menu item.
        pub Confirm,
        /// Performs secondary confirmation action.
        pub SecondaryConfirm,
        /// Selects the previous item in the menu.
        pub SelectPrevious,
        /// Selects the next item in the menu.
        pub SelectNext,
        /// Selects the first item in the menu.
        pub SelectFirst,
        /// Selects the last item in the menu.
        pub SelectLast,
        /// Enters a submenu (navigates to child menu).
        pub SelectChild,
        /// Exits a submenu (navigates to parent menu).
        pub SelectParent,
        /// Restarts the menu from the beginning.
        pub Restart,
    ]
);
