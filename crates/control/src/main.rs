#![expect(clippy::print_stdout, clippy::print_stderr, reason = "command line tool")]

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::net::UnixStream;
use std::path;
use std::path::Path;
use std::path::PathBuf;
use std::process;
use std::process::Stdio;
use std::thread;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;

use clap::Args;
use clap::Parser;
use clap::Subcommand;
use control::Command;
use control::Durations;
use control::Element;
use control::LanguageServerState;
use control::Modifiers;
use control::MouseButton;
use control::MouseCommand;
use control::MouseKind;
use control::Perf;
use control::Rect;
use control::Request;
use control::State;
use control::Text;
use control::Tree;
use control::WindowInfo;
use exception::Exception;
use exception::exception;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Drive a running `ed` for automated GUI testing. Commands that change the UI
/// return once the window has stopped redrawing.
#[derive(Parser)]
#[command(name = "edctl")]
struct Cli {
    /// Socket of the app to control. Defaults to `$ED_CONTROL_SOCKET`, then the
    /// only running app started with `ED_CONTROL`.
    #[arg(long, global = true)]
    socket: Option<PathBuf>,
    /// Window id from `edctl windows`. Defaults to the active window.
    #[arg(long, global = true)]
    window: Option<u64>,
    #[command(subcommand)]
    command: CliCommand,
}

#[derive(Subcommand)]
enum CliCommand {
    /// Start `ed` with automation enabled and wait for its first window.
    Launch {
        /// The app binary. Defaults to `ed` next to this binary.
        #[arg(long)]
        app: Option<PathBuf>,
        /// Use a new, empty data directory instead of the user's.
        #[arg(long, conflicts_with = "user_data_dir")]
        fresh: bool,
        #[arg(long)]
        user_data_dir: Option<PathBuf>,
        /// Seconds to wait for the first window.
        #[arg(long, default_value_t = 60.)]
        timeout: f32,
        /// Paths or URLs to open.
        args: Vec<String>,
    },
    /// List windows.
    Windows {
        #[arg(long)]
        json: bool,
    },
    /// Elements and text painted in the last frame.
    Tree {
        /// Only show elements whose id or text contains this.
        #[arg(long)]
        filter: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Workspace, pane and active editor state as JSON.
    State,
    /// List action names.
    Actions {
        /// Only actions available to the focused element.
        #[arg(long)]
        available: bool,
    },
    /// Key contexts of the focused element and, for the given keystrokes, every
    /// binding with whether its context matches, as JSON.
    Bindings { keystrokes: Vec<String> },
    /// Dispatch an action to the focused element, e.g. `finder::ToggleFinder`. An action that needs
    /// input (`terminal::SendText`) can only be reached through a key bound to it.
    Action { name: String },
    /// Press keystrokes in keymap syntax, e.g. `cmd-p` or `escape`.
    Keys {
        #[arg(required = true)]
        keystrokes: Vec<String>,
    },
    /// Type literal text.
    Type { text: String },
    /// Click an element, a text, or a position.
    Click {
        #[command(flatten)]
        target: Target,
        #[arg(long, value_enum, default_value_t = MouseButton::Left)]
        button: MouseButton,
        /// 2 for a double click.
        #[arg(long, default_value_t = 1)]
        count: usize,
        #[command(flatten)]
        modifiers: ModifierArgs,
    },
    /// Send a single mouse event, e.g. for dragging.
    Mouse {
        #[arg(value_enum)]
        kind: MouseKind,
        #[command(flatten)]
        target: Target,
        #[arg(long, value_enum, default_value_t = MouseButton::Left)]
        button: MouseButton,
        #[command(flatten)]
        modifiers: ModifierArgs,
    },
    /// Scroll over an element, a text, or a position.
    Scroll {
        #[command(flatten)]
        target: Target,
        #[arg(long, default_value_t = 0., allow_negative_numbers = true)]
        dx: f32,
        /// Positive scrolls content down (towards the end).
        #[arg(long, default_value_t = 0., allow_negative_numbers = true)]
        dy: f32,
    },
    /// Write the window as a PNG at device resolution.
    Screenshot {
        path: PathBuf,
        /// Capture the current frame without waiting for animations to settle.
        #[arg(long)]
        no_settle: bool,
    },
    /// Wait until an element or text appears (or disappears).
    Wait {
        #[command(flatten)]
        target: Target,
        /// Wait for the element holding focus to match `--id` instead.
        #[arg(long, requires = "id")]
        focused: bool,
        /// Wait until the target is gone.
        #[arg(long)]
        gone: bool,
        /// Seconds.
        #[arg(long, default_value_t = 10.)]
        timeout: f32,
    },
    /// Wait until language servers have started and finished their work (e.g. indexing).
    WaitLsp {
        /// Only wait for servers with this name, e.g. `rust-analyzer`.
        #[arg(long)]
        server: Option<String>,
        /// Seconds.
        #[arg(long, default_value_t = 120.)]
        timeout: f32,
    },
    /// Resize the window's content area, in logical pixels.
    Resize { width: f32, height: f32 },
    /// Wait until the window stops redrawing.
    Settle,
    /// Start measuring CPU usage and frame times from now.
    PerfReset,
    /// CPU usage and frame times since `perf-reset`.
    Perf {
        #[arg(long)]
        json: bool,
    },
    /// Quit the app.
    Quit,
}

#[derive(Args, Clone)]
struct Target {
    #[command(flatten)]
    selector: Selector,
    /// Pick the n-th (0-based) match when several match.
    #[arg(long, conflicts_with = "at")]
    nth: Option<usize>,
}

#[derive(Args, Clone)]
#[group(required = true, multiple = false)]
struct Selector {
    /// Element id, or a `/`-separated suffix of it.
    #[arg(long)]
    id: Option<String>,
    /// Text painted in the window.
    #[arg(long)]
    text: Option<String>,
    /// Window position in logical pixels, `X,Y`.
    #[arg(long, value_parser = parse_point)]
    at: Option<(f32, f32)>,
}

#[derive(Args, Clone, Copy)]
struct ModifierArgs {
    #[arg(long)]
    cmd: bool,
    #[arg(long)]
    shift: bool,
    #[arg(long)]
    alt: bool,
    #[arg(long)]
    ctrl: bool,
}

impl From<ModifierArgs> for Modifiers {
    fn from(args: ModifierArgs) -> Modifiers {
        Modifiers { cmd: args.cmd, shift: args.shift, alt: args.alt, ctrl: args.ctrl }
    }
}

fn parse_point(value: &str) -> Result<(f32, f32), String> {
    let (x, y) = value.split_once(',').ok_or("expected X,Y")?;
    Ok((
        x.trim().parse().map_err(|err| format!("invalid X: {err}"))?,
        y.trim().parse().map_err(|err| format!("invalid Y: {err}"))?,
    ))
}

fn main() {
    if let Err(error) = run(Cli::parse()) {
        eprintln!("error: {error:#}");
        process::exit(1);
    }
}

fn run(cli: Cli) -> Result<(), Exception> {
    if let CliCommand::Launch { app, fresh, user_data_dir, timeout, args } = cli.command {
        return launch(app, fresh, user_data_dir, timeout, &args);
    }

    let client = Client { socket: resolve_socket(cli.socket)?, window: cli.window };
    match cli.command {
        CliCommand::Launch { .. } => unreachable!("handled above"),
        CliCommand::Windows { json } => {
            let windows: Vec<WindowInfo> = client.request(Command::Windows)?;
            if json {
                print_json(&windows)?;
            } else {
                #[expect(clippy::use_debug, reason = "quotes and escapes the title")]
                for window in windows {
                    println!(
                        "{}{} {:?} {} scale {}",
                        window.id,
                        if window.active { " (active)" } else { "" },
                        window.title,
                        format_rect(&window.bounds),
                        window.scale_factor
                    );
                }
            }
        }
        CliCommand::Tree { filter, json } => {
            let mut tree: Tree = client.request(Command::Tree)?;
            if let Some(filter) = &filter {
                tree.elements.retain(|element| {
                    element.id.contains(filter.as_str())
                        || element.texts.iter().any(|text| text.text.contains(filter.as_str()))
                });
                tree.texts.retain(|text| text.text.contains(filter.as_str()));
            }
            if json { print_json(&tree)? } else { print_tree(&tree) }
        }
        CliCommand::State => print_json(&client.request::<Value>(Command::State)?)?,
        CliCommand::Actions { available } => {
            let names: Vec<String> = client.request(Command::Actions { available })?;
            for name in names {
                println!("{name}");
            }
        }
        CliCommand::Bindings { keystrokes } => {
            print_json(&client.request::<Value>(Command::Bindings { keystrokes: keystrokes.join(" ") })?)?;
        }
        CliCommand::Action { name } => {
            client.request::<Value>(Command::Action { name })?;
        }
        CliCommand::Keys { keystrokes } => {
            client.request::<Value>(Command::Keys { keystrokes: keystrokes.join(" ") })?;
        }
        CliCommand::Type { text } => {
            client.request::<Value>(Command::Type { text })?;
        }
        CliCommand::Click { target, button, count, modifiers } => {
            let (x, y) = client.resolve_point(&target)?;
            let mouse =
                MouseCommand { kind: MouseKind::Click, x, y, button, click_count: count, modifiers: modifiers.into() };
            client.request::<Value>(Command::Mouse(mouse))?;
            println!("clicked {x},{y}");
        }
        CliCommand::Mouse { kind, target, button, modifiers } => {
            let (x, y) = client.resolve_point(&target)?;
            let mouse = MouseCommand { kind, x, y, button, click_count: 1, modifiers: modifiers.into() };
            client.request::<Value>(Command::Mouse(mouse))?;
        }
        CliCommand::Scroll { target, dx, dy } => {
            let (x, y) = client.resolve_point(&target)?;
            client.request::<Value>(Command::Scroll { x, y, dx, dy })?;
        }
        CliCommand::Screenshot { path, no_settle } => {
            let path = path::absolute(&path)?;
            client.request::<Value>(Command::Screenshot { path: path.clone(), no_settle })?;
            println!("{}", path.display());
        }
        CliCommand::Wait { target, focused, gone, timeout } => client.wait(&target, focused, gone, timeout)?,
        CliCommand::WaitLsp { server, timeout } => client.wait_lsp(server.as_deref(), timeout)?,
        CliCommand::Resize { width, height } => {
            client.request::<Value>(Command::Resize { width, height })?;
        }
        CliCommand::Settle => {
            client.request::<Value>(Command::Settle)?;
        }
        CliCommand::PerfReset => {
            client.request::<Value>(Command::PerfReset)?;
        }
        CliCommand::Perf { json } => {
            let perf: Perf = client.request(Command::Perf)?;
            if json { print_json(&perf)? } else { print!("{}", format_perf(&perf)) }
        }
        CliCommand::Quit => {
            client.request::<Value>(Command::Quit)?;
        }
    }
    Ok(())
}

struct Client {
    socket: PathBuf,
    window: Option<u64>,
}

impl Client {
    fn request<T: DeserializeOwned>(&self, command: Command) -> Result<T, Exception> {
        let value = control::send(&self.socket, &Request { window: self.window, command })?;
        Ok(serde_json::from_value(value)?)
    }

    fn resolve_point(&self, target: &Target) -> Result<(f32, f32), Exception> {
        if let Some(point) = target.selector.at {
            return Ok(point);
        }
        let tree: Tree = self.request(Command::Tree)?;
        let matches = find_targets(&tree, target);
        let rect = match (matches.as_slice(), target.nth) {
            ([], _) => return Err(exception!(format!("nothing matches {}", describe_target(target)))),
            (_, Some(nth)) => {
                matches.get(nth).ok_or_else(|| exception!(format!("only {} matches", matches.len())))?.rect
            }
            ([only], None) => only.rect,
            (_, None) => {
                let mut message = format!("{} matches {}; pass --nth:", matches.len(), describe_target(target));
                for (ix, found) in matches.iter().enumerate() {
                    write!(message, "\n  {ix}: {} {}", found.label, format_rect(&found.rect))?;
                }
                return Err(exception!(message));
            }
        };
        Ok(rect.center())
    }

    fn wait(&self, target: &Target, focused: bool, gone: bool, timeout: f32) -> Result<(), Exception> {
        let deadline = Instant::now() + Duration::from_secs_f32(timeout);
        loop {
            let tree: Tree = self.request(Command::Tree)?;
            let found = if focused {
                let id = target.selector.id.as_deref().unwrap_or_default();
                tree.focused.as_deref().is_some_and(|focused| id_matches(focused, id))
            } else {
                !find_targets(&tree, target).is_empty()
            };
            if found != gone {
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err(exception!(format!(
                    "timed out waiting for {}{}",
                    describe_target(target),
                    if gone { " to disappear" } else { "" }
                )));
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    /// Servers report work only once they get to it, so idle has to hold for a
    /// while before it counts.
    fn wait_lsp(&self, server: Option<&str>, timeout: f32) -> Result<(), Exception> {
        const QUIET: Duration = Duration::from_secs(1);
        let deadline = Instant::now() + Duration::from_secs_f32(timeout);
        let mut idle_since = None;
        loop {
            let state: State = self.request(Command::State)?;
            let servers: Vec<LanguageServerState> = state
                .workspace
                .map_or_default(|workspace| workspace.language_servers)
                .into_iter()
                .filter(|status| server.is_none_or(|name| status.name == name))
                .collect();
            let idle = !servers.is_empty() && servers.iter().all(|status| status.work.is_empty());
            if !idle {
                idle_since = None;
            } else if idle_since.get_or_insert_with(Instant::now).elapsed() >= QUIET {
                return Ok(());
            }
            if Instant::now() >= deadline {
                let mut message = format!("timed out waiting for {}", server.unwrap_or("language servers"));
                for status in &servers {
                    write!(message, "\n  {}: {}", status.name, status.work.join(", "))?;
                }
                return Err(exception!(message));
            }
            thread::sleep(Duration::from_millis(200));
        }
    }
}

struct Found {
    label: String,
    rect: Rect,
}

fn find_targets(tree: &Tree, target: &Target) -> Vec<Found> {
    if let Some(id) = &target.selector.id {
        let exact: Vec<&Element> = tree.elements.iter().filter(|element| id_matches(&element.id, id)).collect();
        let elements = if exact.is_empty() {
            tree.elements.iter().filter(|element| element.id.contains(id.as_str())).collect()
        } else {
            exact
        };
        return elements.into_iter().map(|element| Found { label: element.id.clone(), rect: element.bounds }).collect();
    }

    let Some(text) = &target.selector.text else {
        return Vec::new();
    };
    let all_texts = || {
        tree.elements
            .iter()
            .flat_map(|element| element.texts.iter().map(move |text| (element.id.as_str(), text)))
            .chain(tree.texts.iter().map(|text| ("", text)))
    };
    let mut found: Vec<(&str, &Text)> =
        all_texts().filter(|(_, painted)| painted.text.trim() == text.as_str()).collect();
    if found.is_empty() {
        found = all_texts().filter(|(_, painted)| painted.text.contains(text.as_str())).collect();
    }
    found
        .into_iter()
        .map(|(id, painted)| Found { label: format!("{id} {:?}", painted.text), rect: painted.bounds })
        .collect()
}

/// Whether `id` is `pattern` or ends with it on a `/` boundary.
fn id_matches(id: &str, pattern: &str) -> bool {
    id == pattern || id.strip_suffix(pattern).is_some_and(|prefix| prefix.ends_with('/'))
}

fn describe_target(target: &Target) -> String {
    match (&target.selector.id, &target.selector.text) {
        (Some(id), _) => format!("id {id:?}"),
        (_, Some(text)) => format!("text {text:?}"),
        _ => "target".into(),
    }
}

fn format_rect(rect: &Rect) -> String {
    format!("[{},{} {}x{}]", rect.x.round(), rect.y.round(), rect.width.round(), rect.height.round())
}

#[expect(clippy::use_debug, reason = "quotes and escapes the text")]
fn print_tree(tree: &Tree) {
    println!("window {} focused: {}", tree.window, tree.focused.as_deref().unwrap_or("-"));
    for element in &tree.elements {
        let flags = format!(
            "{}{}{}",
            if element.clickable { "c" } else { "-" },
            if element.focusable { "f" } else { "-" },
            if element.focused { "*" } else { "-" }
        );
        let texts: Vec<String> = element.texts.iter().map(|text| format!("{:?}", text.text)).collect();
        println!("{flags} {} {} {}", element.id, format_rect(&element.bounds), texts.join(" "));
    }
    for text in &tree.texts {
        println!("text {} {:?}", format_rect(&text.bounds), text.text);
    }
}

fn format_perf(perf: &Perf) -> String {
    let cpu = &perf.cpu;
    let frames = &perf.frames;
    let process_ms = cpu.process_user_ms + cpu.process_system_ms;
    let percent = |ms: f64| if cpu.wall_ms > 0. { ms / cpu.wall_ms * 100. } else { 0. };
    let per_frame = |value: f64| if frames.frames > 0 { value / frames.frames as f64 } else { 0. };
    let mut out = String::new();
    let durations = |out: &mut String, name: &str, durations: &Durations| {
        writeln!(
            out,
            "  {name:<8} total {:>9.2}  mean {:>7.3}  p50 {:>7.3}  p95 {:>7.3}  max {:>7.3}",
            durations.total_ms, durations.mean_ms, durations.p50_ms, durations.p95_ms, durations.max_ms
        )
        .ok();
    };
    writeln!(out, "wall {:.0} ms", cpu.wall_ms).ok();
    writeln!(
        out,
        "process cpu {:.1} ms ({:.1}% of a core; user {:.1}, system {:.1})",
        process_ms,
        percent(process_ms),
        cpu.process_user_ms,
        cpu.process_system_ms
    )
    .ok();
    writeln!(out, "main thread cpu {:.1} ms ({:.1}%)", cpu.main_thread_ms, percent(cpu.main_thread_ms)).ok();
    writeln!(
        out,
        "instructions {} ({:.0} per frame), cycles {}",
        cpu.instructions,
        per_frame(cpu.instructions as f64),
        cpu.cycles
    )
    .ok();
    writeln!(out, "frames {} drawn, {} presented (ms)", frames.frames, frames.presents).ok();
    durations(&mut out, "draw", &frames.draw);
    durations(&mut out, "build", &frames.build);
    durations(&mut out, "paint", &frames.paint);
    durations(&mut out, "present", &frames.present);
    writeln!(
        out,
        "lines shaped {} ({:.1} per frame, max {})",
        frames.shaped_lines,
        per_frame(frames.shaped_lines as f64),
        frames.shaped_lines_max
    )
    .ok();
    out
}

fn print_json<T: serde::Serialize>(value: &T) -> Result<(), Exception> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn resolve_socket(socket: Option<PathBuf>) -> Result<PathBuf, Exception> {
    if let Some(socket) = socket.or_else(|| env::var_os(control::SOCKET_ENV).map(PathBuf::from)) {
        return Ok(socket);
    }
    let mut live = Vec::new();
    for socket in control::discover_sockets() {
        match UnixStream::connect(&socket) {
            Ok(_) => live.push(socket),
            Err(error) if error.kind() == ErrorKind::ConnectionRefused => {
                fs::remove_file(&socket).ok();
            }
            Err(_) => {}
        }
    }
    match live.len() {
        0 => Err(exception!("no running app with automation enabled; start one with `edctl launch`")),
        1 => Ok(live.remove(0)),
        _ => {
            let sockets: Vec<String> = live.iter().map(|socket| socket.display().to_string()).collect();
            Err(exception!(format!("several apps are running; pass --socket:\n  {}", sockets.join("\n  "))))
        }
    }
}

fn launch(
    app: Option<PathBuf>,
    fresh: bool,
    user_data_dir: Option<PathBuf>,
    timeout: f32,
    args: &[String],
) -> Result<(), Exception> {
    let app = match app {
        Some(app) => app,
        None => env::current_exe()?.with_file_name("ed"),
    };
    let user_data_dir = if fresh {
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?.as_nanos();
        let dir = env::temp_dir().join(format!("ed-control-data-{nanos}"));
        fs::create_dir_all(&dir)?;
        Some(dir)
    } else {
        user_data_dir
    };

    let mut command = process::Command::new(&app);
    if let Some(dir) = &user_data_dir {
        command.arg("--user-data-dir").arg(dir);
    }
    command
        .args(args)
        .env(control::ENABLE_ENV, "1")
        .env_remove(control::SOCKET_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child =
        command.spawn().map_err(|error| exception!(format!("failed to start {}", app.display()), source = error))?;
    let socket = control::socket_path_for_pid(child.id());

    let deadline = Instant::now() + Duration::from_secs_f32(timeout);
    loop {
        if let Some(status) = child.try_wait()? {
            return Err(exception!(format!("{} exited with {status} before opening a window", app.display())));
        }
        let request = Request { window: None, command: Command::Windows };
        if let Ok(windows) = control::send(&socket, &request)
            && windows.as_array().is_some_and(|windows| !windows.is_empty())
        {
            break;
        }
        if Instant::now() >= deadline {
            return Err(exception!(format!("timed out waiting for {} to open a window", app.display())));
        }
        thread::sleep(Duration::from_millis(100));
    }

    println!("pid {}", child.id());
    println!("socket {}", socket.display());
    if let Some(dir) = user_data_dir {
        println!("user data dir {}", dir.display());
        println!("log {}", log_file_for_data_dir(&dir).display());
    }
    Ok(())
}

/// Where `ed --user-data-dir <dir>` writes its log; mirrors `app_paths::log_file`.
fn log_file_for_data_dir(dir: &Path) -> PathBuf {
    dir.join("state").join("logs").join("ed.log")
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::path::PathBuf;

    use control::CpuUsage;
    use control::Durations;
    use control::FrameTimes;
    use control::Perf;

    use super::format_perf;
    use super::log_file_for_data_dir;

    #[test]
    #[ignore = "requires ED_CONTROL_SOCKET from edctl launch --fresh"]
    fn fresh_window_paints_its_root() -> Result<(), exception::Exception> {
        let socket = std::env::var_os(control::SOCKET_ENV).expect("set ED_CONTROL_SOCKET to the fresh instance");
        let client = super::Client { socket: socket.into(), window: None };
        let tree: control::Tree = client.request(control::Command::Tree)?;
        assert!(tree.elements.iter().any(|element| element.bounds.width > 0. && element.bounds.height > 0.));
        Ok(())
    }

    #[test]
    fn log_file_lives_in_data_dir_state() {
        assert_eq!(
            log_file_for_data_dir(Path::new("/tmp/ed-control-data-1")),
            PathBuf::from("/tmp/ed-control-data-1/state/logs/ed.log")
        );
    }

    #[test]
    fn format_perf_reports_shares_and_per_frame_costs() {
        let draw = Durations { total_ms: 20., mean_ms: 2., p50_ms: 1.5, p95_ms: 4., max_ms: 5. };
        let perf = Perf {
            cpu: CpuUsage {
                wall_ms: 1000.,
                process_user_ms: 150.,
                process_system_ms: 50.,
                instructions: 1_000_000,
                cycles: 2_000_000,
                main_thread_ms: 100.,
            },
            frames: FrameTimes {
                frames: 10,
                presents: 12,
                draw,
                shaped_lines: 25,
                shaped_lines_max: 9,
                ..FrameTimes::default()
            },
        };
        let text = format_perf(&perf);
        assert!(text.contains("process cpu 200.0 ms (20.0% of a core; user 150.0, system 50.0)"), "{text}");
        assert!(text.contains("main thread cpu 100.0 ms (10.0%)"), "{text}");
        assert!(text.contains("instructions 1000000 (100000 per frame), cycles 2000000"), "{text}");
        assert!(text.contains("frames 10 drawn, 12 presented"), "{text}");
        assert!(text.contains("p95   4.000"), "{text}");
        assert!(text.contains("lines shaped 25 (2.5 per frame, max 9)"), "{text}");
    }

    #[test]
    fn format_perf_handles_no_frames_or_time() {
        let text = format_perf(&Perf::default());
        assert!(text.contains("(0.0% of a core"), "{text}");
        assert!(text.contains("(0 per frame)"), "{text}");
    }
}
