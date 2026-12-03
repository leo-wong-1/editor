use std::cell::Cell;
use std::ffi::CStr;
use std::ffi::c_void;
use std::os::raw::c_char;
use std::path::Path;
use std::path::PathBuf;
use std::ptr;
use std::rc::Rc;
use std::str;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use anyhow::Context as _;
use anyhow::anyhow;
use block2::RcBlock;
use dispatch2::DispatchQueue;
use futures::channel::oneshot;
use gpui::Action;
use gpui::ActivationPolicy;
use gpui::AnyWindowHandle;
use gpui::BackgroundExecutor;
use gpui::ClipboardItem;
use gpui::CursorStyle;
use gpui::ForegroundExecutor;
use gpui::KeyContext;
use gpui::Keymap;
use gpui::Menu;
use gpui::MenuItem;
use gpui::OsMenu;
use gpui::PathPromptOptions;
use gpui::Platform;
use gpui::PlatformDisplay;
use gpui::PlatformTextSystem;
use gpui::PlatformWindow;
use gpui::Result;
use gpui::SystemMenuType;
use gpui::WindowAppearance;
use gpui::WindowParams;
use gpui_util::ResultExt as _;
use gpui_util::new_std_command;
use itertools::Itertools as _;
use objc2::ClassType as _;
use objc2::DefinedClass as _;
use objc2::MainThreadMarker;
use objc2::MainThreadOnly;
use objc2::class;
use objc2::define_class;
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::AnyClass;
use objc2::runtime::AnyObject;
use objc2::runtime::NSObject;
use objc2::runtime::Sel;
use objc2::sel;
use objc2_app_kit::NSApplication;
use objc2_app_kit::NSEventModifierFlags;
use objc2_app_kit::NSModalResponse;
use objc2_app_kit::NSModalResponseOK;
use objc2_app_kit::NSOpenPanel;
use objc2_app_kit::NSResponder;
use objc2_app_kit::NSSavePanel;
use objc2_app_kit::NSWorkspace;
use objc2_app_kit::NSWorkspaceDidWakeNotification;
use objc2_app_kit::NSWorkspaceWillSleepNotification;
use objc2_core_foundation::CFRunLoop;
use parking_lot::Mutex;

use crate::AppleDispatcher;
use crate::MacDisplay;
use crate::MacWindow;
use crate::events::key_to_menu_equivalent;
use crate::ns::NSInteger;
use crate::ns::array_iter;
use crate::ns::autorelease_pool;
use crate::ns::drain;
use crate::ns::id;
use crate::ns::nil;
use crate::ns_string;
use crate::pasteboard::Pasteboard;
use crate::renderer;
use crate::set_active_window_cursor_style;
use crate::window_appearance;

/// Instance variables of `GPUIApplication` and `GPUIApplicationDelegate`.
///
/// AppKit allocates the application itself (through `sharedApplication`), so these are never
/// set up through `set_ivars`: they must stay valid when zero-filled and must not need `Drop`.
struct PlatformIvars {
    /// The running `MacPlatform`, set for the duration of `MacPlatform::run`.
    platform: Cell<*const MacPlatform>,
}

define_class!(
    // SAFETY: `NSApplication` has no subclassing requirements, and `PlatformIvars` is valid
    // zero-filled and has no `Drop`.
    #[unsafe(super(NSApplication, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GPUIApplication"]
    #[ivars = PlatformIvars]
    struct GPUIApplication;
);

define_class!(
    // SAFETY: `NSResponder` has no subclassing requirements, and `PlatformIvars` is valid
    // zero-filled and has no `Drop`.
    #[unsafe(super(NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "GPUIApplicationDelegate"]
    #[ivars = PlatformIvars]
    struct GPUIApplicationDelegate;

    impl GPUIApplicationDelegate {
        #[unsafe(method(applicationWillFinishLaunching:))]
        fn application_will_finish_launching(&self, notification: id) {
            will_finish_launching(self, notification);
        }

        #[unsafe(method(applicationDidFinishLaunching:))]
        fn application_did_finish_launching(&self, notification: id) {
            did_finish_launching(self, notification);
        }

        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn application_should_handle_reopen(&self, app: id, has_visible_windows: bool) {
            should_handle_reopen(self, app, has_visible_windows);
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn application_will_terminate(&self, notification: id) {
            will_terminate(self, notification);
        }

        #[unsafe(method(handleGPUIMenuItem:))]
        fn handle_gpui_menu_item(&self, item: id) {
            handle_menu_item(self, item);
        }

        // Menu item handlers so that OS save panels have the correct key commands.
        #[unsafe(method(cut:))]
        fn cut(&self, item: id) {
            handle_menu_item(self, item);
        }

        #[unsafe(method(copy:))]
        fn copy(&self, item: id) {
            handle_menu_item(self, item);
        }

        #[unsafe(method(paste:))]
        fn paste(&self, item: id) {
            handle_menu_item(self, item);
        }

        #[unsafe(method(selectAll:))]
        fn select_all(&self, item: id) {
            handle_menu_item(self, item);
        }

        #[unsafe(method(undo:))]
        fn undo(&self, item: id) {
            handle_menu_item(self, item);
        }

        #[unsafe(method(redo:))]
        fn redo(&self, item: id) {
            handle_menu_item(self, item);
        }

        #[unsafe(method(validateMenuItem:))]
        fn validate_menu_item_(&self, item: id) -> bool {
            validate_menu_item(self, item)
        }

        #[unsafe(method(applicationDockMenu:))]
        fn application_dock_menu(&self, app: id) -> id {
            handle_dock_menu(self, app)
        }

        #[unsafe(method(application:openURLs:))]
        fn application_open_urls(&self, app: id, urls: id) {
            open_urls(self, app, urls);
        }

        #[unsafe(method(onScreenParametersChange:))]
        fn on_screen_parameters_change_(&self, notification: id) {
            on_screen_parameters_change(self, notification);
        }

        #[unsafe(method(onSystemSleep:))]
        fn on_system_sleep_(&self, notification: id) {
            on_system_sleep(self, notification);
        }

        #[unsafe(method(onSystemWake:))]
        fn on_system_wake_(&self, notification: id) {
            on_system_wake(self, notification);
        }
    }
);

pub struct MacPlatform(Mutex<MacPlatformState>, MainThreadMarker);

struct MacPlatformState {
    background_executor: BackgroundExecutor,
    foreground_executor: ForegroundExecutor,
    text_system: Arc<dyn PlatformTextSystem>,
    renderer_context: renderer::Context,
    headless: bool,
    activation_policy: ActivationPolicy,
    application_created: bool,
    general_pasteboard: Option<Pasteboard>,
    find_pasteboard: Option<Pasteboard>,
    reopen: Option<Box<dyn FnMut()>>,
    on_displays_changed: Option<Box<dyn FnMut()>>,
    on_system_sleep: Option<Box<dyn FnMut()>>,
    on_system_wake: Option<Box<dyn FnMut()>>,
    system_power_observers_registered: bool,
    quit: Option<Box<dyn FnMut() -> bool>>,
    #[allow(clippy::type_complexity)]
    menu_command: Option<Box<dyn FnMut(&dyn Action)>>,
    #[allow(clippy::type_complexity)]
    validate_menu_command: Option<Box<dyn FnMut(&dyn Action) -> bool>>,
    menu_actions: Vec<Box<dyn Action>>,
    open_urls: Option<Box<dyn FnMut(Vec<String>)>>,
    finish_launching: Option<Box<dyn FnOnce()>>,
    dock_menu: Option<id>,
    /// Mirrors `[NSCursor setHiddenUntilMouseMoves:]` state, which AppKit doesn't expose.
    cursor_visible: Arc<AtomicBool>,
}

/// `NSApplicationActivationPolicy` raw value.
const fn native_activation_policy(policy: ActivationPolicy) -> NSInteger {
    match policy {
        ActivationPolicy::Regular => 0,
        ActivationPolicy::Accessory => 1,
    }
}

unsafe fn shared_application() -> id {
    unsafe { msg_send![class!(NSApplication), sharedApplication] }
}

/// Returns an autoreleased `[[class alloc] init]`.
unsafe fn new_autoreleased(class: &AnyClass) -> id {
    unsafe {
        let object: id = msg_send![class, new];
        msg_send![object, autorelease]
    }
}

/// Returns an autoreleased `NSMenuItem`.
unsafe fn new_menu_item(title: &str, action: Sel, key_equivalent: &str) -> id {
    unsafe {
        let item: id = msg_send![class!(NSMenuItem), alloc];
        let item: id = msg_send![
            item,
            initWithTitle: ns_string(title),
            action: action,
            keyEquivalent: ns_string(key_equivalent)
        ];
        msg_send![item, autorelease]
    }
}

impl MacPlatform {
    pub fn new(headless: bool) -> Self {
        let marker = MainThreadMarker::new().expect("Mac platform not created on main thread");
        let dispatcher = Arc::new(AppleDispatcher::new());

        let text_system = Arc::new(crate::text_system::AppleTextSystem::new());

        let state = Mutex::new(MacPlatformState {
            headless,
            activation_policy: ActivationPolicy::Regular,
            application_created: false,
            text_system,
            background_executor: BackgroundExecutor::new(Arc::<AppleDispatcher>::clone(&dispatcher)),
            foreground_executor: ForegroundExecutor::new(dispatcher),
            renderer_context: renderer::Context::default(),
            general_pasteboard: Pasteboard::general(),
            find_pasteboard: Pasteboard::find(),
            reopen: None,
            quit: None,
            menu_command: None,
            validate_menu_command: None,
            menu_actions: Vec::default(),
            open_urls: None,
            finish_launching: None,
            dock_menu: None,
            on_displays_changed: None,
            on_system_sleep: None,
            on_system_wake: None,
            system_power_observers_registered: false,
            cursor_visible: Arc::new(AtomicBool::new(true)),
        });
        Self(state, marker)
    }

    unsafe fn create_menu_bar(&self, menus: &Vec<Menu>, actions: &mut Vec<Box<dyn Action>>, keymap: &Keymap) -> id {
        unsafe {
            let application_menu = new_autoreleased(class!(NSMenu));

            for menu_config in menus {
                let menu = new_autoreleased(class!(NSMenu));
                let menu_title = ns_string(&menu_config.name);
                let _: () = msg_send![menu, setTitle: menu_title];

                for item_config in &menu_config.items {
                    let menu_item = Self::create_menu_item(item_config, actions, keymap);
                    let _: () = msg_send![menu, addItem: menu_item];
                }

                let menu_item = new_autoreleased(class!(NSMenuItem));
                let _: () = msg_send![menu_item, setTitle: menu_title];
                let _: () = msg_send![menu_item, setSubmenu: menu];
                let _: () = msg_send![application_menu, addItem: menu_item];

                if menu_config.name == "Window" {
                    let app: id = msg_send![GPUIApplication::class(), sharedApplication];
                    let _: () = msg_send![app, setWindowsMenu: menu];
                }
            }

            application_menu
        }
    }

    unsafe fn create_dock_menu(
        &self,
        menu_items: Vec<MenuItem>,
        actions: &mut Vec<Box<dyn Action>>,
        keymap: &Keymap,
    ) -> id {
        unsafe {
            let dock_menu: id = msg_send![class!(NSMenu), new];
            for item_config in menu_items {
                let menu_item = Self::create_menu_item(&item_config, actions, keymap);
                let _: () = msg_send![dock_menu, addItem: menu_item];
            }

            dock_menu
        }
    }

    unsafe fn create_menu_item(item: &MenuItem, actions: &mut Vec<Box<dyn Action>>, keymap: &Keymap) -> id {
        static DEFAULT_CONTEXT: OnceLock<Vec<KeyContext>> = OnceLock::new();

        unsafe {
            match item {
                MenuItem::Separator => msg_send![class!(NSMenuItem), separatorItem],
                MenuItem::Action { name, action, os_action, checked, disabled } => {
                    // Note that this is intentionally using earlier bindings, whereas typically
                    // later ones take display precedence. See the discussion on
                    // https://github.com/zed-industries/zed/issues/23621
                    let keystrokes = keymap
                        .bindings_for_action(action.as_ref())
                        .find_or_first(|binding| {
                            binding.predicate().is_none_or(|predicate| {
                                predicate.eval(DEFAULT_CONTEXT.get_or_init(|| {
                                    let mut workspace_context = KeyContext::new_with_defaults();
                                    workspace_context.add("Workspace");
                                    let mut pane_context = KeyContext::new_with_defaults();
                                    pane_context.add("Pane");
                                    let mut editor_context = KeyContext::new_with_defaults();
                                    editor_context.add("Editor");

                                    pane_context.extend(&editor_context);
                                    workspace_context.extend(&pane_context);
                                    vec![workspace_context]
                                }))
                            })
                        })
                        .map(|binding| binding.keystrokes());

                    let selector = match os_action {
                        Some(gpui::OsAction::Cut) => sel!(cut:),
                        Some(gpui::OsAction::Copy) => sel!(copy:),
                        Some(gpui::OsAction::Paste) => sel!(paste:),
                        Some(gpui::OsAction::SelectAll) => sel!(selectAll:),
                        // "undo:" and "redo:" are always disabled in our case, as
                        // we don't have a NSTextView/NSTextField to enable them on.
                        Some(gpui::OsAction::Undo) => sel!(handleGPUIMenuItem:),
                        Some(gpui::OsAction::Redo) => sel!(handleGPUIMenuItem:),
                        None => sel!(handleGPUIMenuItem:),
                    };

                    let item;
                    if let Some(keystrokes) = keystrokes {
                        if keystrokes.len() == 1 {
                            let keystroke = &keystrokes[0];
                            let mut mask = NSEventModifierFlags(0);
                            for (modifier, flag) in &[
                                (keystroke.modifiers().platform, NSEventModifierFlags::Command),
                                (keystroke.modifiers().control, NSEventModifierFlags::Control),
                                (keystroke.modifiers().alt, NSEventModifierFlags::Option),
                                (keystroke.modifiers().shift, NSEventModifierFlags::Shift),
                            ] {
                                if *modifier {
                                    mask |= *flag;
                                }
                            }

                            item = new_menu_item(name, selector, key_to_menu_equivalent(keystroke.key()).as_ref());
                            let _: () = msg_send![item, setAllowsAutomaticKeyEquivalentLocalization: false];
                            let _: () = msg_send![item, setKeyEquivalentModifierMask: mask.0];
                        } else {
                            item = new_menu_item(name, selector, "");
                        }
                    } else {
                        item = new_menu_item(name, selector, "");
                    }

                    if *checked {
                        // NSControlStateValueOn
                        let _: () = msg_send![item, setState: 1 as NSInteger];
                    }
                    let _: () = msg_send![item, setEnabled: !*disabled];

                    let tag = actions.len().cast_signed();
                    let _: () = msg_send![item, setTag: tag];
                    actions.push(action.boxed_clone());
                    item
                }
                MenuItem::Submenu(Menu { name, items, disabled }) => {
                    let item = new_autoreleased(class!(NSMenuItem));
                    let submenu = new_autoreleased(class!(NSMenu));
                    for item in items {
                        let menu_item = Self::create_menu_item(item, actions, keymap);
                        let _: () = msg_send![submenu, addItem: menu_item];
                    }
                    let _: () = msg_send![item, setSubmenu: submenu];
                    let _: () = msg_send![item, setEnabled: !*disabled];
                    let _: () = msg_send![item, setTitle: ns_string(name)];
                    item
                }
                MenuItem::SystemMenu(OsMenu { name, menu_type }) => {
                    let item = new_autoreleased(class!(NSMenuItem));
                    let submenu = new_autoreleased(class!(NSMenu));
                    let _: () = msg_send![item, setSubmenu: submenu];
                    let _: () = msg_send![item, setTitle: ns_string(name)];

                    match menu_type {
                        SystemMenuType::Services => {
                            let app: id = msg_send![GPUIApplication::class(), sharedApplication];
                            let _: () = msg_send![app, setServicesMenu: item];
                        }
                    }

                    item
                }
            }
        }
    }

    // Before the app finishes launching there is no delegate yet;
    // `did_finish_launching` registers the observers then.
    fn ensure_system_power_observers(&self) {
        if self.0.lock().system_power_observers_registered {
            return;
        }

        // The shared application must be created through `GPUIApplication`, or `run`
        // finds a plain `NSApplication` without the `platform` ivar; only the
        // delegate lookup goes through the typed binding.
        // SAFETY: `GPUIApplication` is registered on first use and `sharedApplication`
        // returns a live NSApplication instance.
        let delegate = unsafe {
            let app: id = msg_send![GPUIApplication::class(), sharedApplication];
            (*(app as *const NSApplication)).delegate()
        };
        if let Some(delegate) = delegate {
            register_system_power_observers(delegate.as_ref());
            self.0.lock().system_power_observers_registered = true;
        }
    }
}

impl Platform for MacPlatform {
    fn background_executor(&self) -> BackgroundExecutor {
        self.0.lock().background_executor.clone()
    }

    fn foreground_executor(&self) -> ForegroundExecutor {
        self.0.lock().foreground_executor.clone()
    }

    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        Arc::clone(&self.0.lock().text_system)
    }

    fn run(&self, on_finish_launching: Box<dyn FnOnce()>) {
        let mut state = self.0.lock();
        if state.headless {
            drop(state);
            on_finish_launching();
            CFRunLoop::run();
        } else {
            state.finish_launching = Some(on_finish_launching);
            drop(state);
        }

        unsafe {
            let app: id = msg_send![GPUIApplication::class(), sharedApplication];
            // An accessory app must not register in the Dock during launch, so its
            // policy has to precede the run loop. `Regular` is applied in
            // `did_finish_launching` instead: setting it this early leaves the menu
            // bar of an unbundled app launched from a terminal unclickable.
            let policy = {
                let mut state = self.0.lock();
                state.application_created = true;
                state.activation_policy
            };
            if policy == ActivationPolicy::Accessory {
                let _: bool = msg_send![app, setActivationPolicy: native_activation_policy(policy)];
            }
            let app_delegate: id = msg_send![GPUIApplicationDelegate::class(), new];
            let _: () = msg_send![app, setDelegate: app_delegate];

            platform_ivar(&*app).set(self);
            platform_ivar(&*app_delegate).set(self);

            let pool = autorelease_pool();
            let _: () = msg_send![app, run];
            drain(pool);

            platform_ivar(&*app).set(ptr::null());
            let app_delegate: id = msg_send![app, delegate];
            platform_ivar(&*app_delegate).set(ptr::null());
        }
        self.0.lock().application_created = false;
    }

    fn quit(&self) {
        // Quitting the app causes us to close windows, which invokes `Window::on_close` callbacks
        // synchronously before this method terminates. If we call `Platform::quit` while holding a
        // borrow of the app state (which most of the time we will do), we will end up
        // double-borrowing the app state in the `on_close` callbacks for our open windows. To solve
        // this, we make quitting the application asynchronous so that we aren't holding borrows to
        // the app state on the stack when we actually terminate the app.

        unsafe {
            DispatchQueue::main().exec_async_f(ptr::null_mut(), quit);
        }

        extern "C" fn quit(_: *mut c_void) {
            unsafe {
                let app = shared_application();
                let _: () = msg_send![app, terminate: nil];
            }
        }
    }

    fn activate(&self, ignoring_other_apps: bool) {
        unsafe {
            let app = shared_application();
            let _: () = msg_send![app, activateIgnoringOtherApps: ignoring_other_apps];
        }
    }

    fn hide(&self) {
        unsafe {
            let app = shared_application();
            let _: () = msg_send![app, hide: nil];
        }
    }

    fn hide_other_apps(&self) {
        unsafe {
            let app = shared_application();
            let _: () = msg_send![app, hideOtherApplications: nil];
        }
    }

    fn unhide_other_apps(&self) {
        unsafe {
            let app = shared_application();
            let _: () = msg_send![app, unhideAllApplications: nil];
        }
    }

    fn main_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        MacDisplay::main().map(|display| Rc::new(display) as Rc<_>)
    }

    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        MacDisplay::all().map(|screen| Rc::new(screen) as Rc<_>).collect()
    }

    fn on_displays_changed(&self, callback: Box<dyn FnMut()>) {
        self.0.lock().on_displays_changed = Some(callback);
    }

    fn active_window(&self) -> Option<AnyWindowHandle> {
        MacWindow::active_window()
    }

    // Returns the windows ordered front-to-back, meaning that the active
    // window is the first one in the returned vec.
    fn window_stack(&self) -> Option<Vec<AnyWindowHandle>> {
        Some(MacWindow::ordered_windows())
    }

    fn open_window(&self, handle: AnyWindowHandle, options: WindowParams) -> Result<Box<dyn PlatformWindow>> {
        let (cursor_visible, foreground_executor, background_executor, renderer_context) = {
            let guard = self.0.lock();
            (
                Arc::clone(&guard.cursor_visible),
                guard.foreground_executor.clone(),
                guard.background_executor.clone(),
                Arc::clone(&guard.renderer_context),
            )
        };

        Ok(Box::new(MacWindow::open(
            handle,
            options,
            cursor_visible,
            foreground_executor,
            background_executor,
            renderer_context,
            self.1,
        )))
    }

    fn window_appearance(&self) -> WindowAppearance {
        unsafe {
            let app = shared_application();
            let appearance: id = msg_send![app, effectiveAppearance];
            window_appearance::window_appearance_from_native(appearance)
        }
    }

    fn open_url(&self, url: &str) {
        unsafe {
            let ns_url: id = msg_send![class!(NSURL), URLWithString: ns_string(url)];
            if ns_url.is_null() {
                log::error!("Failed to create NSURL from string: {url}");
                return;
            }
            let url = ns_url;
            let workspace: id = msg_send![class!(NSWorkspace), sharedWorkspace];
            let _: bool = msg_send![workspace, openURL: url];
        }
    }

    fn on_open_urls(&self, callback: Box<dyn FnMut(Vec<String>)>) {
        self.0.lock().open_urls = Some(callback);
    }

    fn prompt_for_paths(&self, options: PathPromptOptions) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
        use objc2_foundation::NSString;

        let (done_tx, done_rx) = oneshot::channel();
        self.foreground_executor()
            .spawn(async move {
                // AppKit can return nil despite the nonnull annotation on objc2's binding, which
                // would panic. Switch back to NSOpenPanel::openPanel once objc2-app-kit 0.4 fixes it.
                let panel: Option<Retained<NSOpenPanel>> = unsafe { msg_send![class!(NSOpenPanel), openPanel] };
                let Some(panel) = panel else {
                    _ = done_tx.send(Err(anyhow!("macOS could not create the open dialog")));
                    return;
                };
                panel.setCanChooseDirectories(options.directories);
                panel.setCanChooseFiles(options.files);
                panel.setAllowsMultipleSelection(options.multiple);

                panel.setCanCreateDirectories(true);
                panel.setResolvesAliases(false);

                let done_tx = Cell::new(Some(done_tx));
                let handler = RcBlock::new({
                    let panel = panel.clone();
                    move |response: NSModalResponse| {
                        let Some(done_tx) = done_tx.take() else {
                            return;
                        };

                        let result = (response == NSModalResponseOK).then(|| {
                            panel
                                .URLs()
                                .iter()
                                .filter(|url| url.isFileURL())
                                .filter_map(|url| url.to_file_path())
                                .collect::<Vec<_>>()
                        });
                        _ = done_tx.send(Ok(result));
                    }
                });

                if let Some(prompt) = options.prompt {
                    panel.setPrompt(Some(&NSString::from_str(prompt.as_str())));
                }

                panel.beginWithCompletionHandler(&handler);
            })
            .detach();
        done_rx
    }

    fn prompt_for_new_path(
        &self,
        directory: &Path,
        suggested_name: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>>> {
        use objc2_foundation::NSString;
        use objc2_foundation::NSURL;

        let url = NSURL::from_directory_path(directory);
        let suggested_name = suggested_name.map(NSString::from_str);
        let (done_tx, done_rx) = oneshot::channel();
        self.foreground_executor()
            .spawn(async move {
                // Like openPanel, savePanel may return nil despite its nonnull annotation.
                let panel: Option<Retained<NSSavePanel>> = unsafe { msg_send![class!(NSSavePanel), savePanel] };
                let Some(panel) = panel else {
                    _ = done_tx.send(Err(anyhow!("macOS could not create the save dialog")));
                    return;
                };
                panel.setDirectoryURL(url.as_deref());

                if let Some(suggested_name) = suggested_name {
                    panel.setNameFieldStringValue(&suggested_name);
                }

                let done_tx = Cell::new(Some(done_tx));
                let handler = RcBlock::new({
                    let panel = panel.clone();
                    move |response: NSModalResponse| {
                        let Some(done_tx) = done_tx.take() else {
                            return;
                        };

                        let result = (response == NSModalResponseOK)
                            .then(|| {
                                let url = panel.URL().filter(|url| url.isFileURL())?;
                                url.to_file_path()
                            })
                            .flatten();

                        _ = done_tx.send(Ok(result));
                    }
                });

                panel.beginWithCompletionHandler(&handler);
            })
            .detach();

        done_rx
    }

    fn reveal_path(&self, path: &Path) {
        unsafe {
            let path = path.to_path_buf();
            self.0
                .lock()
                .background_executor
                .spawn(async move {
                    let full_path = ns_string(path.to_str().unwrap_or(""));
                    let root_full_path = ns_string("");
                    let workspace: id = msg_send![class!(NSWorkspace), sharedWorkspace];
                    let _: bool = msg_send![
                        workspace,
                        selectFile: full_path,
                        inFileViewerRootedAtPath: root_full_path
                    ];
                })
                .detach();
        }
    }

    fn open_with_system(&self, path: &Path) {
        let path = path.to_owned();
        self.0
            .lock()
            .background_executor
            .spawn(async move {
                #[allow(clippy::disallowed_methods, reason = "running on a background thread, so blocking is fine")]
                new_std_command("open").arg("--").arg(path).status().context("invoking open command").log_err();
            })
            .detach();
    }

    fn on_quit(&self, callback: Box<dyn FnMut() -> bool>) {
        self.0.lock().quit = Some(callback);
    }

    fn on_reopen(&self, callback: Box<dyn FnMut()>) {
        self.0.lock().reopen = Some(callback);
    }

    fn on_app_menu_action(&self, callback: Box<dyn FnMut(&dyn Action)>) {
        self.0.lock().menu_command = Some(callback);
    }

    fn on_validate_app_menu_command(&self, callback: Box<dyn FnMut(&dyn Action) -> bool>) {
        self.0.lock().validate_menu_command = Some(callback);
    }

    fn on_system_sleep(&self, callback: Box<dyn FnMut()>) {
        self.0.lock().on_system_sleep = Some(callback);
        self.ensure_system_power_observers();
    }

    fn on_system_wake(&self, callback: Box<dyn FnMut()>) {
        self.0.lock().on_system_wake = Some(callback);
        self.ensure_system_power_observers();
    }

    fn set_menus(&self, menus: Vec<Menu>, keymap: &Keymap) {
        unsafe {
            let app: id = msg_send![GPUIApplication::class(), sharedApplication];
            let mut state = self.0.lock();
            let actions = &mut state.menu_actions;
            let menu = self.create_menu_bar(&menus, actions, keymap);
            drop(state);
            let _: () = msg_send![app, setMainMenu: menu];
        }
    }

    fn set_dock_menu(&self, menu: Vec<MenuItem>, keymap: &Keymap) {
        unsafe {
            let mut state = self.0.lock();
            let actions = &mut state.menu_actions;
            let new = self.create_dock_menu(menu, actions, keymap);
            if let Some(old) = state.dock_menu.replace(new) {
                let _: () = msg_send![old, release];
            }
        }
    }

    /// Match cursor style to one of the styles available
    /// in macOS's [NSCursor](https://developer.apple.com/documentation/appkit/nscursor).
    fn set_cursor_style(&self, style: CursorStyle) {
        unsafe {
            set_active_window_cursor_style(style);
        }
    }

    fn hide_cursor_until_mouse_moves(&self) {
        let cursor_visible = Arc::clone(&self.0.lock().cursor_visible);
        if !cursor_visible.swap(false, Ordering::Relaxed) {
            return;
        }
        unsafe {
            let _: () = msg_send![class!(NSCursor), setHiddenUntilMouseMoves: true];
        }
    }

    fn mark_cursor_visible(&self) {
        self.0.lock().cursor_visible.store(true, Ordering::Relaxed);
    }

    fn is_cursor_visible(&self) -> bool {
        self.0.lock().cursor_visible.load(Ordering::Relaxed)
    }

    fn should_auto_hide_scrollbars(&self) -> bool {
        #[allow(non_upper_case_globals)]
        const NSScrollerStyleOverlay: NSInteger = 1;

        unsafe {
            let style: NSInteger = msg_send![class!(NSScroller), preferredScrollerStyle];
            style == NSScrollerStyleOverlay
        }
    }

    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        let state = self.0.lock();
        state.general_pasteboard.as_ref()?.read()
    }

    fn write_to_clipboard(&self, item: ClipboardItem) {
        let state = self.0.lock();
        if let Some(pasteboard) = &state.general_pasteboard {
            pasteboard.write(item);
        }
    }

    fn read_from_find_pasteboard(&self) -> Option<ClipboardItem> {
        let state = self.0.lock();
        state.find_pasteboard.as_ref()?.read()
    }

    fn write_to_find_pasteboard(&self, item: ClipboardItem) {
        let state = self.0.lock();
        if let Some(pasteboard) = &state.find_pasteboard {
            pasteboard.write(item);
        }
    }
}

/// Returns the platform ivar of a `GPUIApplication` or `GPUIApplicationDelegate`.
fn platform_ivar(object: &AnyObject) -> &Cell<*const MacPlatform> {
    if let Some(app) = object.downcast_ref::<GPUIApplication>() {
        &app.ivars().platform
    } else if let Some(delegate) = object.downcast_ref::<GPUIApplicationDelegate>() {
        &delegate.ivars().platform
    } else {
        panic!("{object:?} is not the GPUI application or its delegate")
    }
}

unsafe fn get_mac_platform(object: &AnyObject) -> &MacPlatform {
    let platform_ptr = platform_ivar(object).get();
    assert!(!platform_ptr.is_null());
    unsafe { &*platform_ptr }
}

fn will_finish_launching(_this: &AnyObject, _: id) {
    unsafe {
        let user_defaults: id = msg_send![class!(NSUserDefaults), standardUserDefaults];

        // The autofill heuristic controller causes slowdown and high CPU usage.
        // We don't know exactly why. This disables the full heuristic controller.
        //
        // Adapted from: https://github.com/ghostty-org/ghostty/pull/8625
        // Registered (in-memory) rather than set, so nothing is persisted to
        // `~/Library/Preferences`.
        let name = ns_string("NSAutoFillHeuristicControllerEnabled");
        let false_value: id = msg_send![class!(NSNumber), numberWithBool:false];
        let dict: id = msg_send![
            class!(NSDictionary),
            dictionaryWithObject: false_value,
            forKey: name
        ];
        let _: () = msg_send![user_defaults, registerDefaults: dict];

        // No native window tabs. Disabling automatic tabbing before any window or
        // menu exists also keeps AppKit from injecting "Show Tab Bar", "Show All
        // Tabs", "Merge All Windows", etc. into the View and Window menus.
        let () = msg_send![class!(NSWindow), setAllowsAutomaticWindowTabbing: false];
    }
}

fn did_finish_launching(this: &AnyObject, _: id) {
    unsafe {
        let app: id = msg_send![GPUIApplication::class(), sharedApplication];
        let policy = get_mac_platform(this).0.lock().activation_policy;
        let _: bool = msg_send![app, setActivationPolicy: native_activation_policy(policy)];

        let notification_center: *mut AnyObject = msg_send![class!(NSNotificationCenter), defaultCenter];
        // Posted when a display is connected, disconnected, rearranged, or
        // changes mode, which includes its refresh rate.
        let _: () = msg_send![notification_center, addObserver: this,
            selector: sel!(onScreenParametersChange:),
            name: ns_string("NSApplicationDidChangeScreenParametersNotification"),
            object: nil
        ];

        let observer = this;
        let platform = get_mac_platform(this);
        let callback = {
            let mut state = platform.0.lock();
            if (state.on_system_sleep.is_some() || state.on_system_wake.is_some())
                && !state.system_power_observers_registered
            {
                register_system_power_observers(observer);
                state.system_power_observers_registered = true;
            }
            state.finish_launching.take()
        };
        if let Some(callback) = callback {
            callback();
        }
    }
}

/// `observer` must be the app delegate, whose class declares `onSystemSleep:`
/// and `onSystemWake:` (see `GPUIApplicationDelegate`).
fn register_system_power_observers(observer: &AnyObject) {
    let center = NSWorkspace::sharedWorkspace().notificationCenter();
    // SAFETY: both selectors are declared on the delegate class with the
    // notification-handler signature these observers are invoked with.
    unsafe {
        center.addObserver_selector_name_object(
            observer,
            sel!(onSystemSleep:),
            Some(NSWorkspaceWillSleepNotification),
            None,
        );
        center.addObserver_selector_name_object(
            observer,
            sel!(onSystemWake:),
            Some(NSWorkspaceDidWakeNotification),
            None,
        );
    }
}

fn should_handle_reopen(this: &AnyObject, _: id, has_open_windows: bool) {
    if !has_open_windows {
        let platform = unsafe { get_mac_platform(this) };
        let mut lock = platform.0.lock();
        if let Some(mut callback) = lock.reopen.take() {
            drop(lock);
            callback();
            platform.0.lock().reopen.get_or_insert(callback);
        }
    }
}

fn will_terminate(this: &AnyObject, _: id) {
    let platform = unsafe { get_mac_platform(this) };
    let mut lock = platform.0.lock();
    if let Some(mut callback) = lock.quit.take() {
        drop(lock);
        callback();
        platform.0.lock().quit.get_or_insert(callback);
    }
}

fn on_screen_parameters_change(this: &AnyObject, _: id) {
    // Defer to the next run loop iteration to avoid re-entrant borrows of the App RefCell,
    // as NSNotificationCenter delivers this notification synchronously and it may fire while
    // the App is already borrowed (same pattern as quit() above).
    let platform = unsafe { get_mac_platform(this) };
    let platform_ptr = ptr::from_ref::<MacPlatform>(platform) as *mut c_void;
    unsafe {
        DispatchQueue::main().exec_async_f(platform_ptr, on_screen_parameters_change);
    }

    extern "C" fn on_screen_parameters_change(context: *mut c_void) {
        let platform = unsafe { &*(context as *const MacPlatform) };
        let callback = platform.0.lock().on_displays_changed.take();
        if let Some(mut callback) = callback {
            callback();
            platform.0.lock().on_displays_changed.get_or_insert(callback);
        }
    }
}

// Deferred to the main queue like the wake notification. The
// machine keeps running the main run loop for well over a frame after the
// observers return, so the block runs before it suspends.
fn on_system_sleep(this: &AnyObject, _: id) {
    // SAFETY: this is the registered app delegate carrying the platform ivar.
    let platform = unsafe { get_mac_platform(this) };
    let platform_ptr = ptr::from_ref::<MacPlatform>(platform) as *mut c_void;
    // SAFETY: platform lives for the process lifetime while callbacks are registered.
    unsafe {
        DispatchQueue::main().exec_async_f(platform_ptr, on_system_sleep);
    }

    extern "C" fn on_system_sleep(context: *mut c_void) {
        // SAFETY: context is the MacPlatform pointer queued above.
        let platform = unsafe { &*(context as *const MacPlatform) };
        let mut lock = platform.0.lock();
        if let Some(mut callback) = lock.on_system_sleep.take() {
            drop(lock);
            callback();
            platform.0.lock().on_system_sleep.get_or_insert(callback);
        }
    }
}

fn on_system_wake(this: &AnyObject, _: id) {
    // SAFETY: this is the registered app delegate carrying the platform ivar.
    let platform = unsafe { get_mac_platform(this) };
    let platform_ptr = ptr::from_ref::<MacPlatform>(platform) as *mut c_void;
    // SAFETY: platform lives for the process lifetime while callbacks are registered.
    unsafe {
        DispatchQueue::main().exec_async_f(platform_ptr, on_system_wake);
    }

    extern "C" fn on_system_wake(context: *mut c_void) {
        // SAFETY: context is the MacPlatform pointer queued above.
        let platform = unsafe { &*(context as *const MacPlatform) };
        let mut lock = platform.0.lock();
        if let Some(mut callback) = lock.on_system_wake.take() {
            drop(lock);
            callback();
            platform.0.lock().on_system_wake.get_or_insert(callback);
        }
    }
}

fn open_urls(this: &AnyObject, _: id, urls: id) {
    let urls = unsafe {
        array_iter(urls)
            .filter_map(|url| {
                let absolute_string: id = msg_send![url, absoluteString];
                let utf8: *const c_char = msg_send![absolute_string, UTF8String];
                match CStr::from_ptr(utf8).to_str() {
                    Ok(string) => Some(string.to_owned()),
                    Err(err) => {
                        log::error!("error converting path to string: {err}");
                        None
                    }
                }
            })
            .collect::<Vec<_>>()
    };
    let platform = unsafe { get_mac_platform(this) };
    let mut lock = platform.0.lock();
    if let Some(mut callback) = lock.open_urls.take() {
        drop(lock);
        callback(urls);
        platform.0.lock().open_urls.get_or_insert(callback);
    }
}

fn handle_menu_item(this: &AnyObject, item: id) {
    unsafe {
        let platform = get_mac_platform(this);
        let mut lock = platform.0.lock();
        if let Some(mut callback) = lock.menu_command.take() {
            let tag: NSInteger = msg_send![item, tag];
            let index = tag as usize;
            if let Some(action) = lock.menu_actions.get(index) {
                let action = action.boxed_clone();
                drop(lock);
                callback(&*action);
            }
            platform.0.lock().menu_command.get_or_insert(callback);
        }
    }
}

fn validate_menu_item(this: &AnyObject, item: id) -> bool {
    unsafe {
        let mut result = false;
        let platform = get_mac_platform(this);
        let mut lock = platform.0.lock();
        if let Some(mut callback) = lock.validate_menu_command.take() {
            let tag: NSInteger = msg_send![item, tag];
            let index = tag as usize;
            if let Some(action) = lock.menu_actions.get(index) {
                let action = action.boxed_clone();
                drop(lock);
                result = callback(action.as_ref());
            }
            platform.0.lock().validate_menu_command.get_or_insert(callback);
        }
        result
    }
}

fn handle_dock_menu(this: &AnyObject, _: id) -> id {
    unsafe {
        let platform = get_mac_platform(this);
        let state = platform.0.lock();
        if let Some(id) = state.dock_menu { id } else { nil }
    }
}
