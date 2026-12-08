//! Protocol between a running `ed` and the `edctl` automation CLI: a Unix socket,
//! enabled by [`ENABLE_ENV`] or [`SOCKET_ENV`], one line of JSON per message.

use std::env;
use std::fs;
use std::io::BufRead as _;
use std::io::BufReader;
use std::io::Write as _;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::path::PathBuf;
use std::process;

use exception::Exception;
use exception::exception;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;

/// Set to any value to listen on [`socket_path_for_pid`].
pub const ENABLE_ENV: &str = "ED_CONTROL";
/// Set to a path to listen on that socket instead.
pub const SOCKET_ENV: &str = "ED_CONTROL_SOCKET";

const SOCKET_PREFIX: &str = "ed-control-";
const SOCKET_SUFFIX: &str = ".sock";

pub fn socket_path_for_pid(pid: u32) -> PathBuf {
    socket_dir().join(format!("{SOCKET_PREFIX}{pid}{SOCKET_SUFFIX}"))
}

/// The socket the app should listen on, if automation is enabled for this process.
pub fn socket_path_from_env() -> Option<PathBuf> {
    if let Some(path) = env::var_os(SOCKET_ENV) {
        return Some(PathBuf::from(path));
    }
    env::var_os(ENABLE_ENV).map(|_| socket_path_for_pid(process::id()))
}

/// Sockets of apps started with [`ENABLE_ENV`], including stale ones.
pub fn discover_sockets() -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(socket_dir()) else {
        return Vec::new();
    };
    let mut sockets: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(SOCKET_PREFIX) && name.ends_with(SOCKET_SUFFIX))
        })
        .collect();
    sockets.sort();
    sockets
}

fn socket_dir() -> PathBuf {
    // `$TMPDIR` is per user on macOS and short enough for the socket path limit.
    env::temp_dir()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    /// Target window; the active window (or the first one) when unset.
    pub window: Option<u64>,
    pub command: Command,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Command {
    /// List windows. Returns `Vec<WindowInfo>`.
    Windows,
    /// Elements and text painted in the last frame. Returns [`Tree`].
    Tree,
    /// Workspace, pane and editor state. Returns [`State`].
    State,
    /// Registered action names, or only those available to the focused element.
    /// Returns `Vec<String>`.
    Actions {
        available: bool,
    },
    /// Key contexts of the focused element and the bindings for the keystrokes
    /// (keymap syntax, may be empty). Returns [`Bindings`].
    Bindings {
        keystrokes: String,
    },
    /// Dispatch an action, built without input, to the focused element.
    Action {
        name: String,
    },
    /// Space-separated keystrokes in keymap syntax, e.g. `cmd-p enter`.
    Keys {
        keystrokes: String,
    },
    /// Literal text typed one character at a time.
    Type {
        text: String,
    },
    Mouse(MouseCommand),
    /// Scroll by a pixel delta at a window position.
    Scroll {
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
    },
    /// Write the last frame as a PNG at device resolution.
    Screenshot {
        path: PathBuf,
        /// Capture the current frame instead of waiting for the window to settle,
        /// e.g. to see an animation mid-flight.
        #[serde(default)]
        no_settle: bool,
    },
    /// Resize the window's content area, in logical pixels.
    Resize {
        width: f32,
        height: f32,
    },
    /// Wait until the window stops redrawing (or a timeout passes).
    Settle,
    /// Start measuring CPU usage and the window's frame times from now.
    PerfReset,
    /// CPU usage and frame times since `PerfReset`. Returns [`Perf`].
    Perf,
    Quit,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MouseCommand {
    pub kind: MouseKind,
    pub x: f32,
    pub y: f32,
    pub button: MouseButton,
    pub click_count: usize,
    pub modifiers: Modifiers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum MouseKind {
    /// Move, press and release.
    Click,
    Down,
    Up,
    /// Move; reports the button as pressed when dragging.
    Move,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Modifiers {
    pub cmd: bool,
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Response {
    Ok(Value),
    Error(String),
}

/// A rectangle in logical pixels, relative to the window's content area.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub fn center(&self) -> (f32, f32) {
        (self.x + self.width / 2., self.y + self.height / 2.)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: u64,
    pub title: String,
    pub active: bool,
    /// Position on screen and size, in logical pixels.
    pub bounds: Rect,
    pub scale_factor: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tree {
    pub window: u64,
    /// Id of the element that holds focus, if it was painted.
    pub focused: Option<String>,
    /// Elements with an id that take mouse input or focus, in paint order.
    pub elements: Vec<Element>,
    /// Text not painted inside any listed element.
    pub texts: Vec<Text>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Element {
    /// `/`-separated element ids from the root, without view and focus-handle ids.
    pub id: String,
    pub bounds: Rect,
    pub clickable: bool,
    pub focusable: bool,
    pub focused: bool,
    /// Lines of text painted inside this element, but not inside a nested listed element.
    pub texts: Vec<Text>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Text {
    pub text: String,
    pub bounds: Rect,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bindings {
    /// Key contexts from the window root to the focused element.
    pub contexts: Vec<String>,
    /// Bindings for the keystrokes in any context, latest in the keymap first. Of the
    /// matching ones, the deepest context wins, then the earliest listed.
    pub bindings: Vec<Binding>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Binding {
    pub action: String,
    /// The binding's context predicate; unset when it applies everywhere.
    pub context: Option<String>,
    /// Whether the predicate matches the focused element's contexts.
    pub matches: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct State {
    pub window: u64,
    /// The window's bounds, relative to its display.
    pub bounds: Rect,
    /// The visible area (without menu bar and Dock) of the window's display.
    pub display_visible_bounds: Option<Rect>,
    pub workspace: Option<WorkspaceState>,
    /// App-wide; a count that grows as views open and close means callbacks are left behind.
    #[serde(default)]
    pub global_observers: Vec<ObserverCount>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ObserverCount {
    /// The observed global's type path, e.g. `editor::split::GlobalDiffViewStyle`.
    pub name: String,
    pub count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceState {
    pub roots: Vec<PathBuf>,
    /// "editor", "git_history" or "terminal".
    pub mode: String,
    pub panes: Vec<PaneState>,
    /// The Git History mode panes, kept apart from the editor panes.
    pub git_history_panes: Vec<PaneState>,
    /// The Terminal mode panes, kept apart from the editor panes.
    #[serde(default)]
    pub terminal_panes: Vec<PaneState>,
    /// The left, bottom and right docks, in that order.
    pub docks: Vec<DockState>,
    /// The active item, when it is an editor.
    pub active_editor: Option<EditorState>,
    pub language_servers: Vec<LanguageServerState>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DockState {
    /// "left", "bottom" or "right".
    pub position: String,
    pub open: bool,
    /// The persistent name of the panel shown (e.g. "ProjectPanel"), when open.
    pub visible_panel: Option<String>,
    /// Whether keyboard focus is inside the dock.
    pub has_focus: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LanguageServerState {
    pub name: String,
    /// Progress the server reports as in flight (e.g. rust-analyzer's indexing).
    pub work: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PaneState {
    /// The pane the workspace treats as focused (the active one, or a dock's).
    pub focused: bool,
    /// The active pane of its group, where new items open.
    pub active: bool,
    /// Whether keyboard focus is inside the pane.
    pub has_focus: bool,
    pub active_item: Option<usize>,
    pub items: Vec<ItemState>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ItemState {
    pub title: String,
    pub path: Option<PathBuf>,
    pub dirty: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EditorState {
    pub path: Option<PathBuf>,
    pub text: String,
    pub selections: Vec<Selection>,
}

/// Zero-based rows and byte columns.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Selection {
    pub start: Position,
    pub end: Position,
    pub reversed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Position {
    pub row: u32,
    pub column: u32,
}

/// CPU usage and frame times since the last `perf_reset`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Perf {
    pub cpu: CpuUsage,
    pub frames: FrameTimes,
}

/// CPU used by the whole app process, and by its main (UI) thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CpuUsage {
    pub wall_ms: f64,
    pub process_user_ms: f64,
    pub process_system_ms: f64,
    /// Retired instructions of the process; far less noisy than time for comparing builds.
    pub instructions: u64,
    pub cycles: u64,
    pub main_thread_ms: f64,
}

/// The window's drawn frames. `build` is render, layout and prepaint; `present`
/// hands the scene to the GPU renderer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FrameTimes {
    pub frames: usize,
    pub presents: usize,
    pub draw: Durations,
    pub build: Durations,
    pub paint: Durations,
    pub present: Durations,
    /// Lines shaped by the platform text system (line layout cache misses), in total.
    #[serde(default)]
    pub shaped_lines: usize,
    #[serde(default)]
    pub shaped_lines_max: usize,
}

/// Milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Durations {
    pub total_ms: f64,
    pub mean_ms: f64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
}

/// Send one request and wait for its response.
pub fn send(socket: &Path, request: &Request) -> Result<Value, Exception> {
    let mut stream = UnixStream::connect(socket)
        .map_err(|error| exception!(format!("failed to connect to {}", socket.display()), source = error))?;
    let mut line = serde_json::to_string(request)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;

    let mut response = String::new();
    BufReader::new(stream).read_line(&mut response)?;
    if response.is_empty() {
        return Err(exception!("the app closed the connection without responding"));
    }
    match serde_json::from_str::<Response>(&response)? {
        Response::Ok(value) => Ok(value),
        Response::Error(error) => Err(exception!(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_settles_unless_asked_not_to() {
        let command: Command =
            serde_json::from_str(r#"{"method":"screenshot","params":{"path":"/tmp/a.png"}}"#).unwrap();
        assert!(matches!(command, Command::Screenshot { no_settle: false, .. }));
        let command: Command =
            serde_json::from_str(r#"{"method":"screenshot","params":{"path":"/tmp/a.png","no_settle":true}}"#).unwrap();
        assert!(matches!(command, Command::Screenshot { no_settle: true, .. }));
    }

    #[test]
    fn resize_command_round_trips() {
        let json = serde_json::to_string(&Command::Resize { width: 1200., height: 800. }).unwrap();
        assert_eq!(json, r#"{"method":"resize","params":{"width":1200.0,"height":800.0}}"#);
        assert!(matches!(
            serde_json::from_str(&json).unwrap(),
            Command::Resize { width, height } if width == 1200. && height == 800.
        ));
    }

    #[test]
    fn state_global_observers_default_to_empty() {
        let state: State = serde_json::from_str(
            r#"{"window":1,"bounds":{"x":0,"y":0,"width":1,"height":1},"display_visible_bounds":null,"workspace":null}"#,
        )
        .unwrap();
        assert!(state.global_observers.is_empty());
        let json = serde_json::to_string(&State {
            global_observers: vec![ObserverCount { name: "a::G".into(), count: 2 }],
            ..state
        })
        .unwrap();
        assert!(json.ends_with(r#""global_observers":[{"name":"a::G","count":2}]}"#));
    }

    #[test]
    fn bindings_command_round_trips() {
        let json = serde_json::to_string(&Command::Bindings { keystrokes: "cmd-k cmd-s".into() }).unwrap();
        assert_eq!(json, r#"{"method":"bindings","params":{"keystrokes":"cmd-k cmd-s"}}"#);
        assert!(
            matches!(serde_json::from_str(&json).unwrap(), Command::Bindings { keystrokes } if keystrokes == "cmd-k cmd-s")
        );
    }
}
