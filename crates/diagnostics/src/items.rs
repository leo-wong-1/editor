use std::time::Duration;

use editor::Editor;
use editor::actions::GoToDiagnostic;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::SharedString;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use language::Diagnostic;
use multi_buffer::MultiBufferOffset;
use project::project_settings::GoToDiagnosticSeverityFilter;
use ui::Button;
use ui::ButtonCommon as _;
use ui::ButtonLike;
use ui::Clickable as _;
use ui::Color;
use ui::Icon;
use ui::IconSize;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::Tooltip;
use ui::h_flex;
use workspace::StatusItemView;
use workspace::ToolbarItemEvent;
use workspace::Workspace;
use workspace::item::ItemHandle;
use workspace::status_item_color;

use crate::Deploy;
use crate::ProjectDiagnosticsEditor;

/// The status bar item that displays diagnostic counts.
pub struct DiagnosticIndicator {
    summary: project::DiagnosticSummary,
    workspace: WeakEntity<Workspace>,
    current_diagnostic: Option<Diagnostic>,
    active_editor: Option<WeakEntity<Editor>>,
    /// Whether the project diagnostics view is the active pane item.
    diagnostics_active: bool,
    observe_active_editor: Option<Subscription>,

    diagnostics_update: Task<()>,
    diagnostic_summary_update: Task<()>,
}

impl Render for DiagnosticIndicator {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let indicator = h_flex().gap_2().min_w_0().overflow_x_hidden();

        // The error and warning icons are already coloured, so only the check icon
        // takes the accent while project diagnostics is active.
        let diagnostic_indicator = match (self.summary.error_count, self.summary.warning_count) {
            (0, 0) => h_flex()
                .child(Icon::new(icons::CHECK).size(IconSize::Small).color(status_item_color(self.diagnostics_active))),
            (error_count, warning_count) => h_flex()
                .gap_1()
                .when(error_count > 0, |this| {
                    this.child(Icon::new(icons::X_CIRCLE).size(IconSize::Small).color(Color::Error))
                        .child(Label::new(error_count.to_string()).size(LabelSize::Small))
                })
                .when(warning_count > 0, |this| {
                    this.child(Icon::new(icons::WARNING).size(IconSize::Small).color(Color::Warning))
                        .child(Label::new(warning_count.to_string()).size(LabelSize::Small))
                }),
        };

        let status = if let Some(diagnostic) = &self.current_diagnostic {
            let message =
                diagnostic.message.as_str().split_once('\n').map_or(diagnostic.message.as_str(), |(first, _)| first);
            let diagnostics_already_active = self.any_active_diagnostics(cx);
            let tooltip = if diagnostics_already_active { "Next Diagnostic" } else { "Expand Diagnostics" };
            Some(
                Button::new("diagnostic_message", SharedString::new(message))
                    .label_size(LabelSize::Small)
                    .truncate(true)
                    .tab_index(0_isize)
                    .tooltip(move |_window, cx| Tooltip::for_action(tooltip, &GoToDiagnostic::default(), cx))
                    .on_click(cx.listener(|this, _, window, cx| this.go_to_next_diagnostic(window, cx))),
            )
        } else {
            None
        };

        indicator
            .child(
                ButtonLike::new("diagnostic-indicator")
                    .child(diagnostic_indicator)
                    .tab_index(0_isize)
                    .tooltip(move |_window, cx| Tooltip::for_action("Project Diagnostics", &Deploy, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(workspace) = this.workspace.upgrade() {
                            workspace.update(cx, |workspace, cx| {
                                ProjectDiagnosticsEditor::deploy(workspace, &Deploy, window, cx);
                            });
                        }
                    })),
            )
            .children(status)
    }
}

impl DiagnosticIndicator {
    pub fn new(workspace: &Workspace, cx: &mut Context<Self>) -> Self {
        let project = workspace.project();
        cx.subscribe(project, |this, project, event, cx| match event {
            project::Event::DiskBasedDiagnosticsStarted { .. } => {
                cx.notify();
            }

            project::Event::DiskBasedDiagnosticsFinished { .. } | project::Event::LanguageServerRemoved(_) => {
                this.summary = project.read(cx).diagnostic_summary(false, cx);
                cx.notify();
            }

            project::Event::DiagnosticsUpdated { .. } => {
                this.diagnostic_summary_update = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(30)).await;
                    if let Err(error) = this.update(cx, |this, cx| {
                        let summary = project.read(cx).diagnostic_summary(false, cx);
                        if summary != this.summary {
                            this.summary = summary;
                            cx.notify();
                        }
                    }) {
                        log::error!("{error:#}");
                    }
                });
            }

            // lint: expect(wildcard_match) only some variants matter here
            _ => {}
        })
        .detach();

        Self {
            summary: project.read(cx).diagnostic_summary(false, cx),
            active_editor: None,
            diagnostics_active: false,
            workspace: workspace.weak_handle(),
            current_diagnostic: None,
            observe_active_editor: None,
            diagnostics_update: Task::ready(()),
            diagnostic_summary_update: Task::ready(()),
        }
    }

    fn any_active_diagnostics(&self, cx: &Context<Self>) -> bool {
        if let Some(editor) = self.active_editor.as_ref().and_then(WeakEntity::upgrade) {
            editor.read(cx).any_active_diagnostics()
        } else {
            false
        }
    }

    fn go_to_next_diagnostic(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(editor) = self.active_editor.as_ref().and_then(WeakEntity::upgrade) {
            editor.update(cx, |editor, cx| {
                editor.go_to_diagnostic_at_cursor(
                    workspace::searchable::Direction::Next,
                    GoToDiagnosticSeverityFilter::default(),
                    window,
                    cx,
                );
            });
        }
    }

    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    fn update(&mut self, editor: Entity<Editor>, window: &mut Window, cx: &mut Context<Self>) {
        let (snapshot, cursor_position) = editor.update(cx, |editor, cx| {
            let snapshot = editor.display_snapshot(cx);
            let cursor_position = editor.selections.newest::<MultiBufferOffset>(&snapshot).head();
            (snapshot, cursor_position)
        });
        let new_diagnostic = snapshot
            .buffer_snapshot()
            .diagnostics_in_range::<MultiBufferOffset>(cursor_position..cursor_position)
            .filter(|entry| !entry.range.is_empty())
            .min_by_key(|entry| (entry.diagnostic.severity, entry.range.end - entry.range.start))
            .map(|entry| entry.diagnostic);
        if new_diagnostic != self.current_diagnostic.as_ref() {
            let new_diagnostic = new_diagnostic.cloned();
            self.diagnostics_update = cx.spawn_in(window, async move |diagnostics_indicator, cx| {
                cx.background_executor().timer(Duration::from_millis(50)).await;
                diagnostics_indicator
                    .update(cx, |diagnostics_indicator, cx| {
                        diagnostics_indicator.current_diagnostic = new_diagnostic;
                        cx.notify();
                    })
                    .ok();
            });
        }
    }
}

impl EventEmitter<ToolbarItemEvent> for DiagnosticIndicator {}

impl StatusItemView for DiagnosticIndicator {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.diagnostics_active =
            active_pane_item.is_some_and(|item| item.downcast::<ProjectDiagnosticsEditor>().is_some());
        if let Some(editor) = active_pane_item.and_then(<dyn ItemHandle + 'static>::downcast::<Editor>) {
            self.active_editor = Some(editor.downgrade());
            self.observe_active_editor = Some(cx.observe_in(&editor, window, Self::update));
            self.update(editor, window, cx);
        } else {
            self.active_editor = None;
            self.current_diagnostic = None;
            self.observe_active_editor = None;
        }
        cx.notify();
    }
}
