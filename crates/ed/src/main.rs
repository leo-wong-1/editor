use std::backtrace::Backtrace;
use std::panic;
use std::thread;

use ed::control_server;
use exception::Exception;
use exception::exception;
use search::buffer_search;
use shell::shell_env;
mod ed;
mod logger;

use std::cell::RefCell;
use std::env;
use std::io;
use std::io::IsTerminal as _;
use std::path::Path;
use std::process;
use std::rc::Rc;
use std::sync::Arc;

use clap::Parser;
use ed::initialize_keymap;
use ed::initialize_workspace;
use ed::open_listener::OpenListener;
use ed::open_listener::OpenRequest;
use ed::open_listener::RawOpenRequest;
use ed::open_listener::derive_paths_with_position;
use ed::open_listener::open_paths_with_positions;
use editor::Editor;
use fs::Fs;
use futures::FutureExt as _;
use futures::StreamExt as _;
use futures::channel::oneshot;
use gpui::App;
use gpui::AppContext as _;
use gpui::Application;
use gpui::AsyncApp;
use gpui::Task;
use gpui::UpdateGlobal as _;
use language::LanguageRegistry;
use rustc_hash::FxHashMap;
use workspace::SessionWorkspace;
use workspace::Toast;
use workspace::Workspace;
use workspace::WorkspaceActions;
use workspace::notifications::NotificationId;
use workspace::restore_workspace;

fn build_application() -> Application {
    Application::with_platform(Rc::new(gpui_macos::MacPlatform::new(false)))
}

#[expect(clippy::print_stderr, reason = "fatal startup error, the log may not be visible")]
fn files_not_created_on_launch(errors: FxHashMap<io::ErrorKind, Vec<&Path>>) {
    let message = "ed failed to launch";
    let error_details = errors
        .into_iter()
        .filter_map(|(kind, paths)| {
            let mut error_kind_details = match paths.len() {
                0 => return None,
                1 => format!(
                    "{kind} when creating directory {:?}",
                    paths.first().expect("match arm checks for a single entry")
                ),
                _many => format!("{kind} when creating directories {paths:?}"),
            };
            {
                if kind == io::ErrorKind::PermissionDenied {
                    error_kind_details.push_str("\n\nConsider using chown and chmod tools for altering the directories permissions if your user has corresponding rights.");
                    error_kind_details.push_str("\nFor example, `sudo chown $(whoami):staff ~/.config` and `chmod +uwrx ~/.config`");
                }
            }

            Some(error_kind_details)
        })
        .collect::<Vec<_>>().join("\n\n");

    eprintln!("{message}: {error_details}");
    build_application().run(move |cx| {
        if let Ok(window) = cx.open_window(gpui::WindowOptions::default(), |_, cx| cx.new(|_| gpui::Empty)) {
            if let Err(error) = window.update(cx, |_, window, cx| {
                let response = window.prompt(gpui::PromptLevel::Critical, message, Some(&error_details), &["Exit"]);

                cx.spawn_in(window, async move |_, cx| {
                    let result = async {
                        response.await?;
                        cx.update(|_, cx| cx.quit())
                    }
                    .await;
                    if let Err(error) = result {
                        log::error!("{error:#}");
                    }
                })
                .detach();
            }) {
                log::error!("{error:#}");
            }
        } else {
            fail_to_open_window(&exception!(format!("{message}: {error_details}")), cx);
        }
    });
}

fn fail_to_open_window_async(e: &Exception, cx: &AsyncApp) {
    cx.update(|cx| fail_to_open_window(e, cx));
}

#[expect(clippy::print_stderr, reason = "fatal startup error, the log may not be visible")]
fn fail_to_open_window(e: &Exception, _cx: &mut App) {
    log::error!("Failed to open window: {e:#}");
    eprintln!("ed failed to open a window: {e:#}.");
    process::exit(1);
}

#[expect(clippy::print_stdout, clippy::print_stderr, reason = "startup messages before logging is set up")]
fn main() {
    prevent_root_execution();

    let args = Args::parse();

    // `ed --printenv` Outputs environment variables as JSON to stdout
    if args.printenv {
        shell_env::print_env();
        return;
    }

    if let Some(directory) = args.user_data_dir.as_deref() {
        app_paths::set_custom_root_dir(directory);
    }

    let file_errors = init_paths();
    if !file_errors.is_empty() {
        files_not_created_on_launch(file_errors);
        return;
    }

    logger::init();

    if stdout_is_a_pty() {
        logger::init_output_stdout();
    } else {
        let result = logger::init_output_file(app_paths::log_file(), app_paths::old_log_file());
        if let Err(err) = result {
            eprintln!("Could not open log file: {err}... Defaulting to stdout");
            logger::init_output_stdout();
        }
    }
    install_panic_hook();

    if let Err(error) = increase_open_file_limit() {
        log::error!("{error:#}");
    }

    log::info!("========== starting ed version {} ==========", env!("CARGO_PKG_VERSION"));

    let app = build_application();

    let (open_listener, mut open_rx) = OpenListener::new();

    let failed_single_instance_check = if cfg!(debug_assertions) {
        false
    } else {
        use ed::mac_only_instance::IsOnlyInstance;
        use ed::mac_only_instance::ensure_only_instance;
        ensure_only_instance() != IsOnlyInstance::Yes
    };
    if failed_single_instance_check {
        println!("ed is already running");
        return;
    }

    let fs: Arc<Fs> = Fs::new(app.background_executor());
    if !stdout_is_a_pty() {
        app.background_executor()
            .spawn(async {
                if let Err(error) = shell_env::load_login_shell_environment().await {
                    log::error!("{error:#}");
                }
            })
            .detach();
    }

    app.on_open_urls({
        let open_listener = open_listener.clone();
        move |urls| open_listener.open(RawOpenRequest { urls, diff_paths: Vec::new(), ..Default::default() })
    });
    app.on_reopen(move |cx| {
        if LanguageRegistry::try_global(cx).is_some() {
            cx.spawn({
                async move |cx| {
                    if let Err(e) = restore_or_create_workspace(cx).await {
                        fail_to_open_window_async(&e, cx);
                    }
                }
            })
            .detach();
        }
    });

    app.run(move |cx| {
        initialize_keymap(cx);

        Fs::set_global(Arc::clone(&fs), cx);

        OpenListener::set_global(cx, open_listener.clone());

        let languages = Arc::new(LanguageRegistry::new());

        languages::init(&languages, Arc::clone(&fs), cx);

        ed::init(cx);

        LanguageRegistry::set_global(languages, cx);

        // Every workspace shares one set of action handlers, collected here from each crate.
        let mut workspace_actions = WorkspaceActions::default();
        command_palette::init(&mut workspace_actions);

        recent_projects::init(cx);

        editor::init(&mut workspace_actions, cx);
        image_viewer::init(cx);
        diagnostics::init(&mut workspace_actions, cx);

        workspace::init(&mut workspace_actions, cx);

        finder::init(&mut workspace_actions, cx);
        project_panel::init(&mut workspace_actions);
        outline_panel::init(&mut workspace_actions);

        search::init(&mut workspace_actions, cx);
        let mut editor_actions = gpui::ActionTable::default();
        go_to_line::init(&mut editor_actions);
        lsp_locations::init(&mut editor_actions);
        editor::install_actions(editor_actions);
        cx.set_global(workspace::PaneSearchBarCallbacks {
            setup_search_bar: |toolbar, window, cx| {
                let search_bar = cx.new(|cx| search::BufferSearchBar::new(window, cx));
                toolbar.update(cx, |toolbar, cx| {
                    toolbar.add_item(search_bar, window, cx);
                });
            },
            wrap_div_with_search_actions: buffer_search::register_pane_search_actions,
        });
        terminal_view::init(&mut workspace_actions, cx);
        language_selector::init(&mut workspace_actions);
        lsp_command_selector::init(&mut workspace_actions);
        language_tools::init(&mut workspace_actions, cx);

        title_bar::init(&mut workspace_actions, cx);
        git_ui::init(&mut workspace_actions, cx);
        markdown_preview::init(cx);
        svg_preview::init(cx);

        initialize_workspace(&mut workspace_actions, cx);
        workspace_actions.install();
        control_server::init(cx);

        cx.activate(true);

        let urls: Vec<_> = args.paths_or_urls.iter().map(|arg| parse_url_arg(arg, cx)).collect();

        // Check if any diff paths are directories to determine diff_all mode
        let (diff_pairs, _) = args.diff.as_chunks::<2>();
        let diff_all_mode = diff_pairs.iter().any(|[old, new]| Path::new(old).is_dir() || Path::new(new).is_dir());
        let diff_paths = diff_pairs.to_vec();

        if !urls.is_empty() || !diff_paths.is_empty() {
            open_listener.open(RawOpenRequest { urls, diff_paths, diff_all: diff_all_mode });
        }

        let restore_task = match open_rx.try_recv().ok().map(OpenRequest::parse) {
            Some(request) => {
                handle_open_request(request, cx);
                Task::ready(())
            }
            None => cx.spawn({
                async move |cx| {
                    if let Err(e) = restore_or_create_workspace(cx).await {
                        fail_to_open_window_async(&e, cx);
                    }
                }
            }),
        };

        let (first_window_tx, first_window_rx) = oneshot::channel::<()>();
        let first_window_tx = Rc::new(RefCell::new(Some(first_window_tx)));
        let first_window_subscription = cx.observe_new::<Workspace>(move |_, _, _| {
            if let Some(tx) = first_window_tx.borrow_mut().take() {
                tx.send(()).ok();
            }
        });

        let restore_finished = cx.background_spawn(restore_task).shared();

        cx.spawn(async move |cx| {
            let _first_window_subscription = first_window_subscription;
            let first_window_placed = first_window_rx.shared();
            while let Some(urls) = open_rx.next().await {
                // On a macOS cold launch session restore is already running, so wait for a restored
                // window before matching, or this open spawns a redundant one (#61346).
                futures::select_biased! {
                    () = restore_finished.clone() => {}
                    _ = first_window_placed.clone() => {}
                }
                cx.update(|cx| {
                    handle_open_request(OpenRequest::parse(urls), cx);
                });
            }
        })
        .detach();
    });
}

fn handle_open_request(request: OpenRequest, cx: &App) {
    if request.open_paths.is_empty() && request.diff_paths.is_empty() {
        return;
    }
    let fs = Fs::global(cx);
    let task = cx.spawn(async move |cx| {
        let paths_with_position = derive_paths_with_position(fs.as_ref(), request.open_paths).await;
        let (_window, results) = open_paths_with_positions(
            &paths_with_position,
            &request.diff_paths,
            request.diff_all,
            workspace::OpenOptions::default(),
            cx,
        )
        .await?;
        for result in results.into_iter().flatten() {
            if let Err(err) = result {
                log::error!("Error opening path: {err:#}");
            }
        }
        Ok::<_, Exception>(())
    });
    cx.spawn(async move |cx| {
        if let Err(err) = task.await {
            fail_to_open_window_async(&err, cx);
        }
    })
    .detach();
}

pub(crate) async fn restore_or_create_workspace(cx: &mut AsyncApp) -> Result<(), Exception> {
    if let Some(session_workspaces) = restorable_workspaces(cx).await {
        let mut error_count = 0;
        for session_workspace in session_workspaces {
            let result = restore_workspace(session_workspace, cx).await.map(|_| ());

            if let Err(error) = result {
                log::error!("Failed to restore workspace: {error:#}");
                error_count += 1;
            }
        }

        if error_count > 0 {
            let message = if error_count == 1 {
                "Failed to restore 1 workspace. Check logs for details.".to_owned()
            } else {
                format!("Failed to restore {error_count} workspaces. Check logs for details.")
            };

            // Try to find an active workspace to show the toast
            let toast_shown = cx.update(|cx| {
                if let Some(window) = cx.active_window()
                    && let Some(workspace) = window.downcast::<Workspace>()
                {
                    workspace
                        .update(cx, |workspace, _, cx| {
                            workspace.show_toast(Toast::new(NotificationId::unique::<()>(), message.clone()), cx);
                        })
                        .ok();
                    return true;
                }
                false
            });

            // If we couldn't show a toast (no windows opened successfully),
            // open a fallback empty workspace and show the error there
            if !toast_shown {
                log::error!("All workspace restorations failed. Opening fallback empty workspace.");
                cx.update(|cx| {
                    workspace::open_new(&workspace::OpenOptions::default(), cx, |workspace, _window, cx| {
                        workspace.show_toast(Toast::new(NotificationId::unique::<()>(), message), cx);
                    })
                })
                .await?;
            }
        }
    } else {
        cx.update(|cx| {
            workspace::open_new(&workspace::OpenOptions::default(), cx, |workspace, window, cx| {
                Editor::new_file(workspace, &workspace::NewFile, window, cx);
            })
        })
        .await?;
    }

    Ok(())
}

async fn restorable_workspaces(cx: &AsyncApp) -> Option<Vec<SessionWorkspace>> {
    let session = cx.update(|cx| workspace::last_session_workspaces(cx));
    if session.is_empty() {
        let fs = cx.update(|cx| Fs::global(cx));
        workspace::last_opened_workspace_location(fs.as_ref(), cx).await.map(|workspace| vec![workspace])
    } else {
        Some(session)
    }
}

/// Logs panics with a backtrace, then exits so a panic on any thread takes the
/// whole process down (and the macOS crash dialog never shows).
fn install_panic_hook() {
    let old_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let backtrace = Backtrace::force_capture();
        let message = info.payload_as_str().unwrap_or("Box<Any>");
        let location = info.location().map_or_else(|| "<unknown>".to_owned(), ToString::to_string);
        let thread = thread::current();
        let thread_name = thread.name().unwrap_or("<unnamed>");
        log::error!("thread '{thread_name}' panicked at {location}:\n{message}\n{backtrace}");
        logger::flush();
        old_hook(info);
        process::exit(1);
    }));
}

fn init_paths() -> FxHashMap<io::ErrorKind, Vec<&'static Path>> {
    [app_paths::data_dir(), app_paths::logs_dir(), app_paths::temp_dir()].into_iter().fold(
        FxHashMap::default(),
        |mut errors, path| {
            if let Err(e) = std::fs::create_dir_all(path) {
                errors.entry(e.kind()).or_insert_with(Vec::new).push(path);
            }
            errors
        },
    )
}

fn stdout_is_a_pty() -> bool {
    io::stdout().is_terminal()
}

#[derive(Parser, Debug)]
#[command(name = "ed", disable_version_flag = true, max_term_width = 100)]
struct Args {
    /// Paths or URLs to open; `path:line:row` opens a file at a location.
    paths_or_urls: Vec<String>,

    /// Pairs of file paths to diff. Can be specified multiple times.
    /// When directories are provided, recurses into them and shows all changed files in a single multi-diff view.
    #[arg(long, action = clap::ArgAction::Append, num_args = 2, value_names = ["OLD_PATH", "NEW_PATH"])]
    diff: Vec<String>,

    /// One root for everything this instance writes: `<DIR>/data`, `<DIR>/state`
    /// and `<DIR>/cache` replace the XDG bases.
    #[arg(long, value_name = "DIR", verbatim_doc_comment)]
    user_data_dir: Option<String>,

    /// Output current environment variables as JSON to stdout.
    #[arg(long, hide = true)]
    printenv: bool,
}

fn parse_url_arg(arg: &str, _cx: &App) -> String {
    match std::fs::canonicalize(Path::new(&arg)) {
        Ok(path) => format!("file://{}", path.display()),
        Err(_) => {
            if arg.starts_with("file://") {
                arg.into()
            } else {
                format!("file://{arg}")
            }
        }
    }
}

/// Exits when running as root: it would leave root-owned config and state files behind.
#[expect(clippy::print_stderr, reason = "fatal message before logging is set up")]
fn prevent_root_execution() {
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("Error: running ed as root or via sudo is not allowed.");
        process::exit(1);
    }
}

/// Call during startup, before spawning children that will inherit the limit.
fn increase_open_file_limit() -> Result<(), Exception> {
    fn get() -> io::Result<libc::rlimit> {
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        match unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) } {
            0 => Ok(limit),
            _ => Err(io::Error::last_os_error()),
        }
    }

    fn set(soft: libc::rlim_t, hard: libc::rlim_t) -> io::Result<()> {
        let limit = libc::rlimit { rlim_cur: soft, rlim_max: hard };
        match unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    let libc::rlimit { rlim_cur: soft_limit, rlim_max: hard_limit } =
        get().map_err(|error| exception!("getrlimit(RLIMIT_NOFILE)", source = error))?;
    // These are startup targets, not OS ceilings. Preserve higher inherited limits.
    let mut requested_limit = hard_limit.min(10_240);

    while requested_limit > soft_limit {
        let Err(error) = set(requested_limit, hard_limit) else {
            log::info!("raised open file soft limit from {soft_limit} to {requested_limit}");
            return Ok(());
        };

        // Some systems enforce a ceiling below the reported hard limit.
        if error.raw_os_error() != Some(libc::EINVAL) || requested_limit == soft_limit + 1 {
            return Err(error).map_err(|error| exception!("setrlimit(RLIMIT_NOFILE)", source = error));
        }
        requested_limit = soft_limit + (requested_limit - soft_limit) / 2;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::increase_open_file_limit;

    #[test]
    fn increase_open_file_limit_keeps_at_least_the_inherited_limit() {
        let soft_limit = || {
            let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
            assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) }, 0);
            limit.rlim_cur
        };
        let before = soft_limit();
        increase_open_file_limit().unwrap();
        assert!(soft_limit() >= before);
    }
}
