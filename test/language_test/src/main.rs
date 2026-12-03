//! Opens the sample files in `assets/` in a real editor with their language servers, to check
//! syntax and semantic highlighting by eye:
//! `cargo run -p language_test`, or `cargo run -p language_test -- <sample> <file.png>` to
//! save a screenshot of one sample and exit (`<line>` after it scrolls that line to the top).

mod samples;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use editor::Editor;
use fs::Fs;
use gpui::App;
use gpui::AppContext as _;
use gpui::Application;
use gpui::Bounds;
use gpui::Context;
use gpui::Entity;
use gpui::FluentBuilder as _;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::Task;
use gpui::Window;
use gpui::WindowBounds;
use gpui::WindowOptions;
use gpui::div;
use gpui::point;
use gpui::px;
use gpui::size;
use gpui_shared_string::SharedString;
use language::Buffer;
use language::LanguageRegistry;
use project::Project;
use ui::font::ui_font;
use workspace::WorkspaceActions;

const SETTLE_POLL: Duration = Duration::from_millis(100);
/// A screenshot is taken once the sample stayed settled for this many polls.
const SETTLED_POLLS: u32 = 10;
/// A screenshot gives up waiting after this many polls. A language server can take a while:
/// the first run downloads it (`npx`), and rust-analyzer indexes the standard library.
const SETTLE_POLLS_MAX: u32 = 600;

struct LanguageTest {
    project: Entity<Project>,
    samples: Vec<PathBuf>,
    selected: usize,
    editor: Option<Entity<Editor>>,
    opening: Task<()>,
}

impl LanguageTest {
    fn new(selected: usize, samples: Vec<PathBuf>, window: &Window, cx: &mut Context<Self>) -> Self {
        let project = Project::local(LanguageRegistry::global(cx), Fs::global(cx), cx);
        let mut this = Self { project, samples, selected, editor: None, opening: Task::ready(()) };
        this.select(selected, window, cx);
        this
    }

    /// Opens the sample through the project, as the app opens a file: the language comes
    /// from the registry and the file name.
    fn select(&mut self, index: usize, window: &Window, cx: &mut Context<Self>) {
        let Some(path) = self.samples.get(index) else {
            return;
        };
        self.selected = index;
        // The assets folder is a visible worktree: language servers start only for those.
        let worktree =
            self.project.update(cx, |project, cx| project.find_or_create_worktree(samples::assets(), true, cx));
        let project = self.project.clone();
        let path = path.clone();
        self.opening = cx.spawn_in(window, async move |this, cx| {
            if worktree.await.is_err() {
                return;
            }
            let buffer = project.update(cx, |project, cx| project.open_local_buffer(&path, cx));
            let Ok(buffer) = buffer.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                this.editor = Some(cx.new(|cx| Editor::for_buffer(buffer, Some(this.project.clone()), window, cx)));
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    /// Scrolls the open sample so that `row` is its first visible row. False when no sample
    /// is open yet.
    fn scroll_to(&self, row: u32, window: &mut Window, cx: &mut App) -> bool {
        let Some(editor) = &self.editor else {
            return false;
        };
        editor.update(cx, |editor, cx| editor.set_scroll_position(point(0., f64::from(row)), window, cx));
        true
    }

    /// The language servers running for the open sample, by name.
    fn servers(&self, cx: &App) -> Vec<String> {
        let Some(language) =
            self.buffer(cx).and_then(|buffer| buffer.read(cx).language().map(|language| language.name()))
        else {
            return Vec::new();
        };
        let project = self.project.read(cx);
        let mut servers = project
            .language_server_statuses(cx)
            .filter(|(_, status)| status.language_name.as_ref() == Some(&language))
            .map(|(_, status)| status.name.0.to_string())
            .collect::<Vec<_>>();
        servers.sort();
        servers
    }

    /// Whether a language server's semantic tokens are applied to the open sample.
    fn has_semantic_tokens(&self, cx: &App) -> bool {
        self.editor.as_ref().is_some_and(|editor| {
            editor
                .read(cx)
                .display_map
                .read(cx)
                .all_semantic_token_highlights()
                .any(|(_, (tokens, _))| !tokens.is_empty())
        })
    }

    /// Whether the open sample shows its final highlighting: a language without semantic
    /// token rules is done once loaded, the others once the tokens are in and no server is
    /// still working (rust-analyzer sends tokens again when it finishes indexing).
    fn is_settled(&self, cx: &App) -> bool {
        let Some(language) = self.buffer(cx).and_then(|buffer| buffer.read(cx).language()) else {
            return false;
        };
        if language.config().semantic_token_rules.is_empty() {
            return true;
        }
        let working =
            self.project.read(cx).language_server_statuses(cx).any(|(_, status)| !status.pending_work.is_empty());
        self.has_semantic_tokens(cx) && !working
    }

    fn buffer(&self, cx: &App) -> Option<Entity<Buffer>> {
        let editor = self.editor.as_ref()?;
        editor.read(cx).buffer().read(cx).as_singleton()
    }

    /// The language of the open sample and what highlights it.
    fn status(&self, cx: &App) -> SharedString {
        let Some(buffer) = self.buffer(cx) else {
            return "".into();
        };
        let buffer = buffer.read(cx);
        let language = buffer.language().map(|language| language.name());
        samples::status(
            language.as_ref().map(AsRef::as_ref),
            buffer.syntax_name(),
            &self.servers(cx),
            self.has_semantic_tokens(cx),
        )
        .into()
    }
}

impl Render for LanguageTest {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = theme::theme().colors();
        let rows = self.samples.iter().enumerate().map(|(index, path)| {
            let name = SharedString::from(samples::name(path));
            div()
                .id(index)
                .px(px(10.))
                .py(px(3.))
                .rounded(px(4.))
                .when(index == self.selected, |row| row.bg(c.ghost_element_selected))
                .hover(|row| row.bg(c.ghost_element_hover))
                .on_click(cx.listener(move |this, _, window, cx| this.select(index, window, cx)))
                .child(name)
        });
        div()
            .flex()
            .size_full()
            .bg(c.background)
            .text_color(c.text)
            .text_size(px(13.))
            .font_family(ui_font().family.clone())
            .child(
                div().id("samples").flex().flex_col().w(px(200.)).h_full().p(px(6.)).overflow_y_scroll().children(rows),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .h_full()
                    .child(div().id("status").px(px(10.)).py(px(4.)).text_color(c.text_muted).child(self.status(cx)))
                    .child(div().flex_1().bg(c.editor_background).children(self.editor.clone())),
            )
    }
}

#[expect(clippy::print_stderr, reason = "a dev tool reporting to its terminal")]
fn main() {
    let mut args = std::env::args_os().skip(1);
    let sample = args.next();
    // Language servers are found through the login shell's environment, which the project
    // captures by running this binary with `--printenv` (as `ed` does).
    if sample.as_deref() == Some("--printenv".as_ref()) {
        util::shell_env::print_env();
        return;
    }
    let screenshot = args.next().map(PathBuf::from);
    let top_row = args.next().and_then(|line| samples::top_row(&line.to_string_lossy()));
    let samples = samples::list();
    let selected = match &sample {
        Some(sample) => {
            let Some(selected) = samples.iter().position(|path| path.file_name() == Some(sample.as_os_str())) else {
                eprintln!("no sample named {}", sample.display());
                return;
            };
            selected
        }
        None => 0,
    };

    Application::with_platform(Rc::new(gpui_macos::MacPlatform::new(false))).run(move |cx: &mut App| {
        let fs = Fs::new(cx.background_executor().clone());
        Fs::set_global(Arc::clone(&fs), cx);
        let languages = Arc::new(LanguageRegistry::new(cx.background_executor().clone()));
        languages::init(Arc::clone(&languages), fs, cx);
        LanguageRegistry::set_global(languages, cx);
        let mut workspace_actions = WorkspaceActions::default();
        editor::init(&mut workspace_actions, cx);
        workspace::init(&mut workspace_actions, cx);

        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1100.), px(860.)), cx))),
            ..WindowOptions::default()
        };
        let window = cx.open_window(options, |window, cx| {
            window.on_window_should_close(cx, |_, cx| {
                cx.quit();
                true
            });
            cx.new(|cx| LanguageTest::new(selected, samples, window, cx))
        });
        let Ok(window) = window else {
            cx.quit();
            return;
        };
        let Some(path) = screenshot else {
            cx.activate(true);
            return;
        };
        cx.spawn(async move |cx| {
            // Let the sample load. A language takes a moment to load, and until then the file
            // name picks the grammar. A sample without a language waits it out, and so does one
            // whose language server is missing or sends no tokens.
            let mut settled = 0;
            let mut top_row = top_row;
            for _ in 0..SETTLE_POLLS_MAX {
                cx.background_executor().timer(SETTLE_POLL).await;
                // The window is not on screen, so nothing draws it. An editor that was never
                // drawn has no visible rows, and skips a server's token refresh.
                cx.update_window(window.into(), |_, window, cx| window.draw_if_dirty(cx)).ok();
                let is_settled = window
                    .update(cx, |this, window, cx| {
                        if let Some(row) = top_row
                            && this.scroll_to(row, window, cx)
                        {
                            top_row = None;
                            return false;
                        }
                        this.is_settled(cx)
                    })
                    .unwrap_or(true);
                settled = if is_settled { settled + 1 } else { 0 };
                if settled == SETTLED_POLLS {
                    break;
                }
            }
            let image = cx.update_window(window.into(), |_, window, cx| {
                window.draw_if_dirty(cx);
                window.capture_image()
            });
            if let Ok(Ok(image)) = image
                && let Err(error) = image.save(&path)
            {
                eprintln!("failed to write {}: {error}", path.display());
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
