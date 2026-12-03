use gpui_shared_string::SharedString;

use crate::Action;
// lint: expect(module_cycle)
use crate::App;
use crate::Platform;

/// A menu of the application, either a main menu or a submenu.
pub struct Menu {
    /// The name of the menu.
    pub name: SharedString,

    /// The items in the menu.
    pub items: Vec<MenuItem>,

    /// Whether this menu is disabled.
    pub disabled: bool,
}

/// OS menus are menus that are recognized by the operating system
/// This allows the operating system to provide specialized items for
/// these menus.
pub struct OsMenu {
    /// The name of the menu.
    pub name: SharedString,

    /// The type of menu.
    pub menu_type: SystemMenuType,
}

/// The type of system menu.
#[derive(Copy, Clone, Eq, PartialEq)]
pub enum SystemMenuType {
    /// The 'Services' menu in the Application menu on macOS.
    Services,
}

/// The different kinds of items that can be in a menu.
pub enum MenuItem {
    /// A separator between items.
    Separator,

    /// A submenu.
    Submenu(Menu),

    /// A menu, managed by the system (for example, the Services menu on macOS).
    SystemMenu(OsMenu),

    /// An action that can be performed.
    Action {
        /// The name of this menu item.
        name: SharedString,

        /// The action to perform when this menu item is selected.
        action: Box<dyn Action>,

        /// The OS Action that corresponds to this action, if any
        /// See [`OsAction`] for more information.
        os_action: Option<OsAction>,

        /// Whether this action is checked.
        checked: bool,

        /// Whether this action is disabled.
        disabled: bool,
    },
}

impl MenuItem {
    /// Creates a new menu item that is a separator.
    pub const fn separator() -> Self {
        Self::Separator
    }

    /// Creates a new menu item that is a submenu.
    pub const fn submenu(menu: Menu) -> Self {
        Self::Submenu(menu)
    }

    /// Creates a new submenu that is populated by the OS.
    pub fn os_submenu(name: impl Into<SharedString>, menu_type: SystemMenuType) -> Self {
        Self::SystemMenu(OsMenu { name: name.into(), menu_type })
    }

    /// Creates a new menu item that invokes an action.
    pub fn action(name: impl Into<SharedString>, action: impl Action) -> Self {
        Self::Action { name: name.into(), action: Box::new(action), os_action: None, checked: false, disabled: false }
    }

    /// Creates a new menu item that invokes an action and has an OS action.
    pub fn os_action(name: impl Into<SharedString>, action: impl Action, os_action: OsAction) -> Self {
        Self::Action {
            name: name.into(),
            action: Box::new(action),
            os_action: Some(os_action),
            checked: false,
            disabled: false,
        }
    }
}

// TODO: As part of the global selections refactor, these should
// be moved to GPUI-provided actions that make this association
// without leaking the platform details to GPUI users

/// OS actions are actions that are recognized by the operating system
/// This allows the operating system to provide specialized behavior for
/// these actions.
#[derive(Copy, Clone, Eq, PartialEq)]
pub enum OsAction {
    /// The 'cut' action.
    Cut,

    /// The 'copy' action.
    Copy,

    /// The 'paste' action.
    Paste,

    /// The 'select all' action.
    SelectAll,

    /// The 'undo' action.
    Undo,

    /// The 'redo' action.
    Redo,
}

// lint: expect(module_cycle)
pub(crate) fn init_app_menus(platform: &dyn Platform, cx: &App) {
    platform.on_validate_app_menu_command(Box::new({
        // lint: expect(module_cycle)
        let cx = cx.to_async();
        // lint: expect(module_cycle)
        move |action| cx.app.upgrade().is_some_and(|app| app.borrow_mut().update(|cx| cx.is_action_available(action)))
    }));

    platform.on_app_menu_action(Box::new({
        // lint: expect(module_cycle)
        let cx = cx.to_async();
        move |action| {
            // lint: expect(module_cycle)
            if let Some(app) = cx.app.upgrade() {
                // lint: expect(module_cycle)
                app.borrow_mut().update(|cx| cx.dispatch_action(action));
            }
        }
    }));
}
