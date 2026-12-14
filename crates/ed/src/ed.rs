use actions::menu;
use diagnostics::items::DiagnosticIndicator;
use exception::Exception;
use exception::exception;
use go_to_line::cursor_position::CursorPosition;
use search::search_status_button::SearchButton;
use ui::font;
mod active_file_path;
mod app_menus;
pub(crate) mod control_server;
mod cpu_usage;
mod keymap;

pub(crate) mod mac_only_instance;

pub(crate) mod open_listener;

use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::Arc;

use actions::About;
use actions::Quit;
use app_menus::app_menus;
use editor::Editor;
use git_ui::branch_diff::BranchDiffToolbar;
use git_ui::commit_view::CommitViewToolbar;
use git_ui::git_panel::GitPanel;
use git_ui::project_diff::ProjectDiffToolbar;
use git_ui::solo_diff_view::SoloDiffGitToolbar;
use git_ui::solo_diff_view::SoloDiffStyleToolbar;
use gpui::App;
use gpui::AppContext as _;
use gpui::Bounds;
use gpui::Context;
use gpui::Entity;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::PathPromptOptions;
use gpui::Render;
use gpui::RenderImage;
use gpui::SharedString;
use gpui::Size;
use gpui::Styled as _;
use gpui::SvgRenderer;
use gpui::Task;
use gpui::TitlebarOptions;
use gpui::VisualContext as _;
use gpui::WeakEntity;
use gpui::Window;
use gpui::WindowBounds;
use gpui::WindowHandle;
use gpui::WindowKind;
use gpui::WindowOptions;
use gpui::actions;
use gpui::img;
use gpui::point;
use gpui::px;
use image_viewer::ImageInfo;
use language::Capability;
use language_tools::lsp_button::LspButton;
use language_tools::lsp_log_view::LspLogToolbarItemView;
use outline_panel::OutlinePanel;
use project_panel::ProjectPanel;
use search::project_search::ProjectSearchBar;
use terminal_view::terminal_panel::TerminalPanel;
use ui::Button;
use ui::ButtonCommon as _;
use ui::ButtonStyle;
use ui::Clickable as _;
use ui::FixedWidth as _;
use ui::Headline;
use ui::v_flex;
use workspace::CloseIntent;
use workspace::CloseProject;
use workspace::CloseWindow;
use workspace::NewWindow;
use workspace::OpenLog;
use workspace::Pane;
use workspace::Workspace;
use workspace::WorkspaceActions;
use workspace::notifications::NotificationId;
use workspace::notifications::simple_message_notification::MessageNotification;
use workspace::open_new;
use workspace::with_active_or_new_workspace;

actions!(
    ed,
    [
        /// Hides the application window.
        Hide,
        /// Hides all other application windows.
        HideOthers,
        /// Minimizes the current window.
        Minimize,
        /// Shows all hidden windows.
        ShowAll,
        /// Toggles fullscreen mode.
        ToggleFullScreen,
        /// Zooms the window.
        Zoom,
    ]
);

pub(crate) fn init(cx: &mut App) {
    cx.on_action(|_: &Hide, cx| cx.hide());

    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());

    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(quit);

    // Logging to stdout means there is no log file for `OpenLog` to open.
    if !crate::stdout_is_a_pty() {
        cx.on_action(|_: &OpenLog, cx| {
            with_active_or_new_workspace(cx, |_, window, cx| {
                open_log_file(window, cx);
            });
        });
    }

    cx.on_action(|_: &About, cx| {
        open_about_window(cx);
    });
}

pub(crate) fn initialize_workspace(workspace_actions: &mut WorkspaceActions, cx: &mut App) {
    sync_theme_appearance(cx.window_appearance(), cx);

    cx.observe_new(|_: &mut Workspace, window, cx| {
        let Some(window) = window else {
            return;
        };

        // The OS appearance may have flipped while no window was open to report it.
        sync_theme_appearance(window.appearance(), cx);
        window.observe_appearance(|window, cx| sync_theme_appearance(window.appearance(), cx)).detach();

        // The window's workspace can be replaced, so look up the current root
        // when the window is asked to close.
        window.on_window_should_close(cx, move |window, cx| {
            let Some(workspace) = window.root::<Workspace>().flatten() else {
                return true;
            };
            // We'll handle closing asynchronously
            workspace.update(cx, |workspace, cx| workspace.close_window(&CloseWindow, window, cx));
            false
        });
    })
    .detach();

    register_actions(workspace_actions);

    cx.observe_new(move |workspace: &mut Workspace, window, cx| {
        let Some(window) = window else {
            return;
        };

        let workspace_handle = cx.entity();
        let center_pane = workspace.active_pane().clone();
        initialize_pane(workspace, &center_pane, window, cx);
        // Created with the workspace too, before the `PaneAdded` subscription below.
        let git_history_pane = workspace.git_history_pane().clone();
        initialize_pane(workspace, &git_history_pane, window, cx);

        cx.subscribe_in(&workspace_handle, window, {
            move |workspace, _, event, window, cx| match event {
                workspace::Event::PaneAdded(pane) => {
                    initialize_pane(workspace, pane, window, cx);
                }
                workspace::Event::OpenBundledFile { text, title, language } => {
                    open_bundled_file(workspace, text.clone(), title, language, window, cx);
                }
                // lint: expect(wildcard_match) only some variants matter here
                _ => {}
            }
        })
        .detach();

        let search_button = cx.new(|_| SearchButton::new());
        let diagnostic_summary = cx.new(|cx| DiagnosticIndicator::new(workspace, cx));
        let activity_indicator = activity_indicator::ActivityIndicator::new(workspace, window, cx);
        let active_buffer_language = cx.new(|_| language_selector::ActiveBufferLanguage::new(workspace));
        let image_info = cx.new(|_cx| ImageInfo::new(workspace));

        let lsp_button = cx.new(|cx| LspButton::new(workspace, window, cx));

        let cursor_position = cx.new(|_| CursorPosition::new(workspace));
        let active_file_path = cx.new(|_| active_file_path::ActiveFilePath::new(workspace));
        workspace.status_bar().update(cx, |status_bar, cx| {
            status_bar.add_left_item(search_button, window, cx);
            status_bar.add_left_item(lsp_button, window, cx);
            status_bar.add_left_item(diagnostic_summary, window, cx);
            status_bar.add_left_item(activity_indicator, window, cx);
            status_bar.add_left_item(active_file_path, window, cx);
            status_bar.add_right_item(active_buffer_language, window, cx);
            status_bar.add_right_item(cursor_position, window, cx);
            status_bar.add_right_item(image_info, window, cx);
        });

        let panels_task = initialize_panels(window, cx);
        workspace.set_panels_task(panels_task);

        if !workspace.has_active_modal(window, cx) {
            workspace.focus_handle(cx).focus(window, cx);
        }
    })
    .detach();
}

fn initialize_panels(window: &Window, cx: &Context<Workspace>) -> Task<Result<(), Exception>> {
    cx.spawn_in(window, async move |workspace_handle, cx| {
        fn add_panel(
            panel: Result<Entity<impl workspace::Panel>, Exception>,
            workspace_handle: &WeakEntity<Workspace>,
            cx: &mut gpui::AsyncWindowContext,
        ) {
            match panel.map_err(|error| exception!(source = error, "failed to load panel")) {
                Ok(panel) => {
                    if let Err(error) = workspace_handle.update_in(cx, |workspace, window, cx| {
                        workspace.add_panel(panel, window, cx);
                    }) {
                        log::error!("{error:#}");
                    }
                }
                Err(error) => log::error!("{error:#}"),
            }
        }

        let project_panel = ProjectPanel::load(&workspace_handle, cx);
        let outline_panel = OutlinePanel::load(&workspace_handle, cx);
        let terminal_panel = TerminalPanel::load(&workspace_handle, cx);
        let git_panel = GitPanel::load(&workspace_handle, cx);
        add_panel(project_panel, &workspace_handle, cx);
        add_panel(outline_panel, &workspace_handle, cx);
        add_panel(terminal_panel, &workspace_handle, cx);
        add_panel(git_panel, &workspace_handle, cx);

        workspace_handle.update(cx, |workspace, cx| {
            workspace.finish_dock_restoration(cx);
        })?;

        Ok::<_, Exception>(())
    })
}

fn register_actions(workspace_actions: &mut WorkspaceActions) {
    workspace_actions.register_action(|_, _: &Minimize, window, _| {
        window.minimize_window();
    });
    workspace_actions.register_action(|_, _: &Zoom, window, _| {
        window.zoom_window();
    });
    workspace_actions.register_action(|_, _: &ToggleFullScreen, window, _| {
        window.toggle_fullscreen();
    });
    workspace_actions.register_action(|workspace, action: &workspace::Open, window, cx| {
        workspace::prompt_for_open_path_and_open(
            workspace,
            PathPromptOptions { files: true, directories: true, multiple: true, prompt: None },
            action.create_new_window.unwrap_or(false),
            window,
            cx,
        );
    });
    workspace_actions.register_action(|workspace, _: &workspace::OpenFiles, window, cx| {
        workspace::prompt_for_open_path_and_open(
            workspace,
            PathPromptOptions { files: true, directories: true, multiple: true, prompt: None },
            true,
            window,
            cx,
        );
    });
    workspace_actions.register_action(|_, _: &actions::IncreaseUiFontSize, _window, cx| {
        font::adjust_ui_font_size(cx, |size| size + px(1.0));
    });
    workspace_actions.register_action(|_, _: &actions::DecreaseUiFontSize, _window, cx| {
        font::adjust_ui_font_size(cx, |size| size - px(1.0));
    });
    workspace_actions.register_action(|_, _: &actions::ResetUiFontSize, _window, cx| {
        font::reset_ui_font_size(cx);
    });
    workspace_actions.register_action(|_, _: &actions::IncreaseBufferFontSize, _window, cx| {
        font::adjust_buffer_font_size(cx, |size| size + px(1.0));
    });
    workspace_actions.register_action(|_, _: &actions::DecreaseBufferFontSize, _window, cx| {
        font::adjust_buffer_font_size(cx, |size| size - px(1.0));
    });
    workspace_actions.register_action(|_, _: &actions::ResetBufferFontSize, _window, cx| {
        font::reset_buffer_font_size(cx);
    });
    workspace_actions.register_action(|_, _: &actions::ResetAllZoom, _window, cx| {
        font::reset_ui_font_size(cx);
        font::reset_buffer_font_size(cx);
    });
    workspace_actions.register_action({
        move |_, _: &NewWindow, _, cx| {
            open_new(&workspace::OpenOptions::default(), cx, |_, _, cx| {
                cx.activate(true);
            })
            .detach();
        }
    });
    workspace_actions.register_action({
        move |_, _: &CloseProject, window, cx| {
            let Some(window_handle) = window.window_handle().downcast::<Workspace>() else {
                return;
            };
            cx.spawn_in(window, async move |workspace, cx| {
                let result = async {
                    let should_continue = workspace
                        .update_in(cx, |workspace, window, cx| {
                            workspace.prepare_to_close(CloseIntent::ReplaceWindow, window, cx)
                        })?
                        .await?;
                    if should_continue {
                        cx.update(|_, cx| {
                            Workspace::new_local(
                                Vec::new(),
                                Some(window_handle),
                                None,
                                workspace::OpenMode::Activate,
                                cx,
                            )
                        })?
                        .await?;
                    }
                    Ok::<_, Exception>(())
                }
                .await;
                if let Err(error) = result {
                    log::error!("{error:#}");
                }
            })
            .detach();
        }
    });
}

fn initialize_pane(workspace: &Workspace, pane: &Entity<Pane>, window: &mut Window, cx: &mut Context<Workspace>) {
    pane.update(cx, |pane, cx| {
        pane.toolbar().update(cx, |toolbar, cx| {
            let solo_diff_style_toolbar = cx.new(SoloDiffStyleToolbar::new);
            toolbar.add_item(solo_diff_style_toolbar, window, cx);
            let diff_style_toolbar = cx.new(|_| editor::DiffStyleToolbar::default());
            toolbar.add_item(diff_style_toolbar, window, cx);
            let project_search_bar = cx.new(|_| ProjectSearchBar::new());
            toolbar.add_item(project_search_bar, window, cx);
            let lsp_log_item = cx.new(|_| LspLogToolbarItemView::new());
            toolbar.add_item(lsp_log_item, window, cx);
            let project_diff_toolbar = cx.new(|cx| ProjectDiffToolbar::new(workspace, cx));
            toolbar.add_item(project_diff_toolbar, window, cx);
            let branch_diff_toolbar = cx.new(BranchDiffToolbar::new);
            toolbar.add_item(branch_diff_toolbar, window, cx);
            let solo_diff_git_toolbar = cx.new(SoloDiffGitToolbar::new);
            toolbar.add_item(solo_diff_git_toolbar, window, cx);
            let commit_view_toolbar = cx.new(|_| CommitViewToolbar::new());
            toolbar.add_item(commit_view_toolbar, window, cx);
            // Last, so a docked search bar leads the right-hand group (it is laid out in reverse).
            let buffer_search_bar = cx.new(|cx| search::BufferSearchBar::new(window, cx));
            toolbar.add_item(buffer_search_bar, window, cx);
        });
    });
}

/// The About window shows the icon at 64 px; the SVG is authored at 1024.
fn about_icon(renderer: &SvgRenderer) -> Arc<RenderImage> {
    let svg = renderer.parse_svg(include_bytes!("../resources/app-icon.svg")).expect("the bundled app icon parses");
    renderer.render_parsed(&svg, 64. / 1024.).expect("the bundled app icon renders")
}

fn open_about_window(cx: &mut App) {
    struct AboutWindow {
        ok_focus_handle: FocusHandle,
        app_icon: Arc<RenderImage>,
        message: SharedString,
    }

    impl AboutWindow {
        fn new(cx: &mut Context<Self>) -> Self {
            let app_name = "ed";
            let version = env!("CARGO_PKG_VERSION");

            let message: SharedString = format!("{app_name} {version}").into();

            Self { ok_focus_handle: cx.focus_handle(), app_icon: about_icon(&cx.svg_renderer()), message }
        }
    }

    static ABOUT_WINDOW_ACTIONS: std::sync::LazyLock<gpui::ActionTable<AboutWindow>> = std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<AboutWindow>::default();
        t.add(|_, _: &menu::Cancel, window, _| window.remove_window());
        t.add(|_, _: &menu::Confirm, window, _| window.remove_window());
        t
    });

    impl Render for AboutWindow {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            v_flex()
                .id("about-window")
                .track_focus(&self.ok_focus_handle)
                .action_table(&cx.entity(), &ABOUT_WINDOW_ACTIONS)
                .size_full()
                .bg(theme::theme().colors().editor_background)
                .text_color(theme::theme().colors().text)
                .p_4()
                .pt_8()
                .gap_3()
                .items_center()
                .justify_between()
                .child(
                    v_flex()
                        .gap_2()
                        .items_center()
                        .child(img(Arc::clone(&self.app_icon)).size_16().flex_none())
                        .child(Headline::new(self.message.clone())),
                )
                .child(Button::new("ok", "OK").width(px(96.)).style(ButtonStyle::Outlined).on_click(cx.listener(
                    |_, _, window, _cx| {
                        window.remove_window();
                    },
                )))
        }
    }

    impl Focusable for AboutWindow {
        fn focus_handle(&self, _cx: &App) -> FocusHandle {
            self.ok_focus_handle.clone()
        }
    }

    // Don't open about window twice
    if let Some(existing) = cx.windows().into_iter().find_map(|w| w.downcast::<AboutWindow>()) {
        if let Err(error) = existing.update(cx, |about_window, window, cx| {
            window.activate_window();
            about_window.ok_focus_handle.focus(window, cx);
        }) {
            log::error!("{error:#}");
        }
        return;
    }

    let window_size = Size { width: px(280.), height: px(200.) };
    // Open on the display the user is working on rather than the primary one.
    let display_id = cx.main_display().map(|display| display.id());

    if let Err(error) = cx.open_window(
        WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some("About ed".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(12.), px(12.))),
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(display_id, window_size, cx))),
            display_id,
            is_resizable: false,
            is_minimizable: false,
            kind: WindowKind::Floating,
            ..Default::default()
        },
        |window, cx| {
            let about_window = cx.new(AboutWindow::new);
            let focus_handle = about_window.read(cx).ok_focus_handle.clone();
            window.activate_window();
            focus_handle.focus(window, cx);
            about_window
        },
    ) {
        log::error!("{error:#}");
    }
}

fn quit(_: &Quit, cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut workspace_windows: Vec<WindowHandle<Workspace>> = cx.update(|cx| {
            cx.windows().into_iter().filter_map(|window| window.downcast::<Workspace>()).collect::<Vec<_>>()
        });

        // If multiple windows have unsaved changes, and need a save prompt,
        // prompt in the active window before switching to a different window.
        cx.update(|cx| {
            workspace_windows.sort_by_key(|window| window.is_active(cx) == Some(false));
        });

        if !workspace::prepare_windows_to_quit(&workspace_windows, cx).await {
            return;
        }

        cx.update(|cx| cx.quit());
    })
    .detach();
}

fn open_log_file(window: &Window, cx: &Context<Workspace>) {
    const MAX_LINES: usize = 1000;
    let log_language = language::LanguageRegistry::global(cx).language_for_name("log");
    let fs = fs::Fs::global(cx);
    cx.spawn_in(window, async move |workspace, cx| {
        let log = {
            let result = futures::join!(fs.load(app_paths::old_log_file()), fs.load(app_paths::log_file()));
            match result {
                (Err(_), Err(e)) => Err(e),
                (old_log, new_log) => {
                    let mut lines = VecDeque::with_capacity(MAX_LINES);
                    for line in
                        old_log.iter().flat_map(|log| log.lines()).chain(new_log.iter().flat_map(|log| log.lines()))
                    {
                        if lines.len() == MAX_LINES {
                            lines.pop_front();
                        }
                        lines.push_back(line);
                    }
                    Ok(lines.into_iter().flat_map(|line| [line, "\n"]).collect::<String>())
                }
            }
        };

        let log = match log {
            Ok(log) => log,
            Err(e) => {
                struct OpenLogError;

                workspace
                    .update(cx, |workspace, cx| {
                        workspace.show_notification(&NotificationId::unique::<OpenLogError>(), cx, |cx| {
                            cx.new(|cx| {
                                MessageNotification::new(
                                    format!(
                                        "Unable to access/open log file at path \
                                                    {}: {e:#}",
                                        app_paths::log_file().display()
                                    ),
                                    cx,
                                )
                            })
                        });
                    })
                    .ok();
                return;
            }
        };
        async move {
            let project = workspace.read_with(cx, |workspace, _| workspace.project().clone()).ok()?;
            let buffer = project.update(cx, |project, cx| project.create_buffer(log_language, false, cx)).await.ok()?;
            buffer.update(cx, |buffer, cx| {
                buffer.set_capability(Capability::ReadOnly, cx);
                buffer.set_text(log, cx);
            });

            let editor = cx
                .new_window_entity(|window, cx| {
                    let mut editor = Editor::single_file(buffer, Some(project), window, cx);
                    editor.buffer().update(cx, |buffer, cx| buffer.set_title("Log".into(), cx));
                    editor.set_read_only(true);
                    let last_multi_buffer_offset = editor.buffer().read(cx).len(cx);
                    editor.change_selections(editor::SelectionEffects::default(), window, cx, |s| {
                        s.select_ranges(Some(last_multi_buffer_offset..last_multi_buffer_offset));
                    });
                    editor
                })
                .ok()?;

            workspace
                .update_in(cx, |workspace, window, cx| {
                    workspace.add_item_to_active_pane(Box::new(editor), None, true, window, cx);
                })
                .ok()
        }
        .await;
    })
    .detach();
}

/// The theme appearance for an OS window appearance.
const fn theme_appearance(appearance: gpui::WindowAppearance) -> theme::Appearance {
    match appearance {
        gpui::WindowAppearance::Light => theme::Appearance::Light,
        gpui::WindowAppearance::Dark => theme::Appearance::Dark,
    }
}

/// Makes the theme follow the OS light/dark appearance, repainting every window when it flips.
/// The native window chrome isn't overridden, so it follows the OS too.
fn sync_theme_appearance(appearance: gpui::WindowAppearance, cx: &mut App) {
    if theme::built_in::set_appearance(theme_appearance(appearance)) {
        cx.refresh_windows();
    }
}

/// The keymap and menus are built-in and static: they're built once at startup, against the
/// keyboard layout active at launch.
pub(crate) fn initialize_keymap(cx: &mut App) {
    let bindings = keymap::keymap();
    cx.bind_keys(bindings);
    let menus = app_menus(cx);
    cx.set_menus(menus);
    cx.set_dock_menu(vec![gpui::MenuItem::action("New Window", NewWindow)]);
}

fn open_bundled_file(
    workspace: &mut Workspace,
    text: Cow<'static, str>,
    title: &'static str,
    language: &'static str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let existing = workspace.items_of_type::<Editor>(cx).find(|editor| {
        editor.read_with(cx, |editor, cx| {
            editor.read_only(cx)
                && editor.title(cx).as_ref() == title
                && editor.buffer().read(cx).as_singleton().is_some_and(|buffer| buffer.read(cx).file().is_none())
        })
    });
    if let Some(existing) = existing {
        workspace.activate_item(&existing, true, true, window, cx);
        return;
    }

    let language = language::LanguageRegistry::global(cx).language_for_name(language);
    let project = workspace.project().clone();
    let buffer = project.update(cx, move |project, cx| project.create_buffer(language, false, cx));
    cx.spawn_in(window, async move |workspace, cx| {
        let result = async {
            let buffer = buffer.await?;
            buffer.update(cx, |buffer, cx| {
                buffer.set_text(text.into_owned(), cx);
                buffer.set_capability(Capability::ReadOnly, cx);
            });
            workspace.update_in(cx, |workspace, window, cx| {
                workspace.add_item_to_active_pane(
                    Box::new(cx.new(|cx| {
                        let mut editor = Editor::single_file(buffer, Some(project.clone()), window, cx);
                        editor.buffer().update(cx, |buffer, cx| buffer.set_title(title.into(), cx));
                        editor.set_read_only(true);
                        editor
                    })),
                    None,
                    true,
                    window,
                    cx,
                );
            })
        }
        .await;
        if let Err(error) = result {
            log::error!("{error:#}");
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use gpui::WindowAppearance;
    use theme::Appearance;

    use super::about_icon;
    use super::theme_appearance;

    #[test]
    fn about_icon_is_rasterized_for_a_64_px_slot() {
        let icon = about_icon(&gpui::SvgRenderer::new());
        let size = icon.size(0);
        let side = (64. * gpui::SMOOTH_SVG_SCALE_FACTOR) as i32;
        assert_eq!((i32::from(size.width), i32::from(size.height)), (side, side));
        assert!(icon.as_bytes(0).unwrap().as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0));
    }

    #[test]
    fn theme_appearance_follows_window_appearance() {
        assert_eq!(theme_appearance(WindowAppearance::Light), Appearance::Light);
        assert_eq!(theme_appearance(WindowAppearance::Dark), Appearance::Dark);
    }
}
