//! Opens the sample files in `assets/` in a real editor, to check syntax highlighting by eye:
//! `cargo run -p language_test`, or `cargo run -p language_test -- <sample> <file.png>` to
//! save a screenshot of one sample and exit.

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
use gpui::px;
use gpui::size;
use gpui_shared_string::SharedString;
use language::LanguageRegistry;
use project::Project;
use ui::font::ui_font;
use workspace::WorkspaceActions;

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
        let buffer = self.project.update(cx, |project, cx| project.open_local_buffer(path, cx));
        self.opening = cx.spawn_in(window, async move |this, cx| {
            let Ok(buffer) = buffer.await else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                // No project: language servers are not started, so this shows parsing only.
                this.editor = Some(cx.new(|cx| Editor::for_buffer(buffer, None, window, cx)));
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    /// Resolves once the open sample is not being parsed.
    fn parsed(&self, cx: &App) -> Option<impl Future<Output = ()> + use<>> {
        let buffer = self.editor.as_ref()?.read(cx).buffer().read(cx).as_singleton()?;
        Some(buffer.read(cx).parsing_idle())
    }

    /// The language of the open sample and what highlights it.
    fn status(&self, cx: &App) -> SharedString {
        let buffer = self.editor.as_ref().and_then(|editor| editor.read(cx).buffer().read(cx).as_singleton());
        let Some(buffer) = buffer else {
            return "".into();
        };
        let buffer = buffer.read(cx);
        let language = buffer.language().map(|language| language.name());
        samples::status(language.as_ref().map(AsRef::as_ref), buffer.fallback_syntax_name()).into()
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
                    .child(div().px(px(10.)).py(px(4.)).text_color(c.text_muted).child(self.status(cx)))
                    .child(div().flex_1().bg(c.editor_background).children(self.editor.clone())),
            )
    }
}

#[expect(clippy::print_stderr, reason = "a dev tool reporting to its terminal")]
fn main() {
    let mut args = std::env::args_os().skip(1);
    let sample = args.next();
    let screenshot = args.next().map(PathBuf::from);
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
            // Let the sample load. Its first draw starts the parse, so draw, wait for the
            // parse, and capture the next draw.
            cx.background_executor().timer(Duration::from_millis(500)).await;
            // Through the untyped handle: drawing renders the root view, which a typed update
            // would still hold.
            cx.update_window(window.into(), |_, window, cx| window.draw_if_dirty(cx)).ok();
            if let Ok(Some(parsed)) = window.update(cx, |this, _, cx| this.parsed(cx)) {
                parsed.await;
            }
            cx.background_executor().timer(Duration::from_millis(100)).await;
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
