//! TextDiffView currently provides a UI for displaying differences between the clipboard and selected text.

use std::any::Any;
use std::any::TypeId;
use std::cmp;
use std::ops::Range;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use actions::editor::DiffClipboardWithSelectionData;
use buffer_diff::BufferDiff;
use editor::DiffViewStyle;
use editor::Editor;
use editor::EditorEvent;
use editor::HiddenUnstagedDiffHunkRenderer;
use editor::SplittableEditor;
use exception::Exception;
use futures::FutureExt as _;
use futures::select_biased;
use gpui::App;
use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::IntoElement;
use gpui::Render;
use gpui::SharedString;
use gpui::Task;
use gpui::Window;
use language::Buffer;
use language::Capability;
use multi_buffer::MultiBuffer;
use multi_buffer::ToPoint as _;
use path::PathExt as _;
use project::Project;
use project::ProjectPath;
use rope::Point;
use text::OffsetRangeExt as _;
use ui::Color;
use ui::Icon;
use workspace::Item;
use workspace::ItemNavHistory;
use workspace::Workspace;
use workspace::item::ItemEvent;
use workspace::item::SaveOptions;
use workspace::searchable::SearchableItemHandle;

pub(crate) struct TextDiffView {
    diff_editor: Entity<SplittableEditor>,
    title: SharedString,
    path: Option<SharedString>,
    buffer_changes_tx: watch::Sender<()>,
    _recalculate_diff_task: Task<Result<(), Exception>>,
}

const RECALCULATE_DIFF_DEBOUNCE: Duration = Duration::from_millis(250);

impl TextDiffView {
    pub(crate) fn open(
        diff_data: &DiffClipboardWithSelectionData,
        workspace: &Workspace,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Task<Result<Entity<Self>, Exception>>> {
        let source_editor = diff_data.editor.clone().downcast::<Editor>().ok()?;

        let selection_data = source_editor.update(cx, |editor, cx| {
            let multibuffer = editor.buffer();
            let multibuffer_snapshot = multibuffer.read(cx).snapshot(cx);
            let first_selection = editor.selections.newest_anchor();

            let (source_buffer, buffer_range) =
                multibuffer_snapshot.anchor_range_to_buffer_anchor_range(first_selection.range())?;
            let max_point = source_buffer.max_point();
            let buffer_range = buffer_range.to_point(source_buffer);
            let source_buffer = multibuffer.read(cx).buffer(source_buffer.buffer_id())?;

            if buffer_range.is_empty() {
                let full_range = Point::new(0, 0)..max_point;
                return Some((source_buffer, full_range));
            }

            let expanded_start = Point::new(buffer_range.start.row, 0);
            let expanded_end = if buffer_range.end.column > 0 {
                let next_row = buffer_range.end.row + 1;
                cmp::min(max_point, Point::new(next_row, 0))
            } else {
                buffer_range.end
            };
            Some((source_buffer, expanded_start..expanded_end))
        });

        let Some((source_buffer, expanded_selection_range)) = selection_data else {
            log::warn!("There should always be at least one selection in ed. This is a bug.");
            return None;
        };

        source_editor.update(cx, |source_editor, cx| {
            let multibuffer = source_editor.buffer();
            let mb_range = {
                let mb = multibuffer.read(cx);
                let start_anchor = mb.buffer_point_to_anchor(&source_buffer, expanded_selection_range.start, cx);
                let end_anchor = mb.buffer_point_to_anchor(&source_buffer, expanded_selection_range.end, cx);
                start_anchor.zip(end_anchor).map(|(s, e)| {
                    let snapshot = mb.snapshot(cx);
                    s.to_point(&snapshot)..e.to_point(&snapshot)
                })
            };

            if let Some(range) = mb_range {
                source_editor.change_selections(editor::SelectionEffects::default(), window, cx, |s| {
                    s.select_ranges(vec![range]);
                });
            }
        });

        let source_buffer_snapshot = source_buffer.read(cx).snapshot();
        let mut clipboard_text = diff_data.clipboard_text.clone();

        if !clipboard_text.ends_with('\n') {
            clipboard_text.push('\n');
        }

        let workspace = workspace.weak_handle();
        let clipboard_buffer =
            build_clipboard_buffer(clipboard_text, &source_buffer, expanded_selection_range.clone(), cx);
        let diff_buffer = cx.new(|cx| {
            let mut diff =
                BufferDiff::new_with_base_text_buffer(&source_buffer_snapshot.text, clipboard_buffer.clone(), cx);
            diff.set_operations(Arc::new(buffer_diff::RestoreDiffOperations));
            diff
        });

        let expanded_selection_range = source_buffer_snapshot.anchor_range_outside(expanded_selection_range);
        let task = window.spawn(cx, async move |cx| {
            update_diff_buffer(&diff_buffer, &source_buffer, &clipboard_buffer, cx).await;

            workspace.update_in(cx, |workspace, window, cx| {
                let source_range = expanded_selection_range.to_point(source_buffer.read(cx));

                let project = workspace.project().clone();
                let workspace_entity = cx.entity();
                let diff_view = cx.new(|cx| {
                    TextDiffView::new(
                        clipboard_buffer,
                        source_editor,
                        source_buffer,
                        source_range,
                        diff_buffer,
                        project,
                        workspace_entity,
                        window,
                        cx,
                    )
                });

                let pane = workspace.active_pane();
                pane.update(cx, |pane, cx| {
                    pane.add_item(Box::new(diff_view.clone()), true, true, None, window, cx);
                });

                diff_view
            })
        });

        Some(task)
    }

    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    fn new(
        clipboard_buffer: Entity<Buffer>,
        source_editor: Entity<Editor>,
        source_buffer: Entity<Buffer>,
        source_range: Range<Point>,
        diff_buffer: Entity<BufferDiff>,
        project: Entity<Project>,
        workspace: Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let multibuffer = cx.new(|cx| {
            let mut multibuffer = MultiBuffer::new(Capability::ReadWrite);

            multibuffer.set_excerpts_for_buffer(source_buffer.clone(), [source_range], 0, cx);

            multibuffer.add_diff(diff_buffer.clone(), cx);
            multibuffer
        });
        let diff_editor = cx.new(|cx| {
            let splittable =
                SplittableEditor::new(DiffViewStyle::global(cx), multibuffer, project, workspace, window, cx);
            splittable.set_diff_hunk_renderer(Some(Arc::new(HiddenUnstagedDiffHunkRenderer)), cx);
            splittable
        });

        let (mut buffer_changes_tx, mut buffer_changes_rx) = watch::channel(());
        if diff_buffer.read(cx).snapshot(cx).buffer_version() != &source_buffer.read(cx).version() {
            buffer_changes_tx.send(()).ok();
        }

        cx.subscribe(&source_buffer, move |this, _, event, _| match event {
            language::BufferEvent::Edited | language::BufferEvent::LanguageChanged(_) => {
                this.buffer_changes_tx.send(()).ok();
            }
            // lint: expect(wildcard_match) only some variants matter here
            _ => {}
        })
        .detach();

        let editor = source_editor.read(cx);
        let title = editor.buffer().read(cx).title(cx).to_string();
        let selection_location_text = selection_location_text(editor, cx);
        let selection_location_title =
            selection_location_text.as_ref().map(|text| format!("{title} @ {text}")).unwrap_or(title);

        let path = editor
            .buffer()
            .read(cx)
            .as_singleton()
            .and_then(|b| b.read(cx).file().map(|f| f.full_path(cx).compact().to_string_lossy().into_owned()))
            .unwrap_or_else(|| MultiBuffer::DEFAULT_TITLE.into());

        let selection_location_path = selection_location_text.map(|text| format!("{path} @ {text}")).unwrap_or(path);

        Self {
            diff_editor,
            title: format!("Clipboard ↔ {selection_location_title}").into(),
            path: Some(format!("Clipboard ↔ {selection_location_path}").into()),
            buffer_changes_tx,
            _recalculate_diff_task: cx.spawn(async move |_, cx| {
                while buffer_changes_rx.recv().await.is_ok() {
                    loop {
                        let mut timer = cx.background_executor().timer(RECALCULATE_DIFF_DEBOUNCE).fuse();
                        let mut recv = pin!(buffer_changes_rx.recv().fuse());
                        select_biased! {
                            () = timer => break,
                            _ = recv => {}
                        }
                    }

                    log::trace!("start recalculating");
                    update_diff_buffer(&diff_buffer, &source_buffer, &clipboard_buffer, cx).await;
                    log::trace!("finish recalculating");
                }
                Ok(())
            }),
        }
    }
}

fn build_clipboard_buffer(
    text: String,
    source_buffer: &Entity<Buffer>,
    replacement_range: Range<Point>,
    cx: &mut App,
) -> Entity<Buffer> {
    let source_buffer_snapshot = source_buffer.read(cx).snapshot();
    cx.new(|cx| {
        let mut buffer = Buffer::local(source_buffer_snapshot.text(), cx);
        let language = source_buffer.read(cx).language().cloned();
        if let Some(language_registry) = source_buffer.read(cx).language_registry() {
            buffer.set_language_registry(language_registry);
        }
        buffer.set_language(language, cx);

        let range_start = source_buffer_snapshot.point_to_offset(replacement_range.start);
        let range_end = source_buffer_snapshot.point_to_offset(replacement_range.end);
        buffer.edit([(range_start..range_end, text)], None, cx);

        buffer.set_capability(Capability::ReadOnly, cx);

        buffer
    })
}

async fn update_diff_buffer(
    diff: &Entity<BufferDiff>,
    source_buffer: &Entity<Buffer>,
    clipboard_buffer: &Entity<Buffer>,
    cx: &mut AsyncApp,
) {
    let source_buffer_snapshot = source_buffer.read_with(cx, |buffer, _| buffer.snapshot());
    let base_buffer_snapshot = clipboard_buffer.read_with(cx, |buffer, _| buffer.snapshot());
    let base_text = Arc::<str>::from(base_buffer_snapshot.text());

    let update = diff
        .update(cx, |diff, cx| {
            diff.update_diff(
                source_buffer_snapshot.text.clone(),
                &base_buffer_snapshot,
                Some(Arc::clone(&base_text)),
                cx,
            )
        })
        .await;

    diff.update(cx, |diff, cx| diff.set_snapshot(update, cx));
}

impl EventEmitter<EditorEvent> for TextDiffView {}

impl Focusable for TextDiffView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.diff_editor.focus_handle(cx)
    }
}

impl Item for TextDiffView {
    type Event = EditorEvent;

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<Icon> {
        Some(Icon::new(icons::DIFF).color(Color::Muted))
    }

    fn tab_content_text(&self, _detail: usize, _: &App) -> SharedString {
        self.title.clone()
    }

    fn tab_tooltip_text(&self, _: &App) -> Option<SharedString> {
        self.path.clone()
    }

    fn to_item_events(event: &EditorEvent, f: &mut dyn FnMut(ItemEvent)) {
        Editor::to_item_events(event, f);
    }

    fn deactivated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.diff_editor.update(cx, |editor, cx| editor.deactivated(window, cx));
    }

    fn act_as_type<'a>(
        &'a self,
        type_id: TypeId,
        self_handle: &'a Entity<Self>,
        cx: &'a App,
    ) -> Option<gpui::AnyEntity> {
        if type_id == TypeId::of::<Self>() {
            Some(self_handle.clone().into())
        } else if type_id == TypeId::of::<SplittableEditor>() {
            Some(self.diff_editor.clone().into())
        } else if type_id == TypeId::of::<Editor>() {
            Some(self.diff_editor.read(cx).rhs_editor().clone().into())
        } else {
            None
        }
    }

    fn as_searchable(&self, _: &Entity<Self>, _: &App) -> Option<Box<dyn SearchableItemHandle>> {
        Some(Box::new(self.diff_editor.clone()))
    }

    fn for_each_project_item(&self, cx: &App, f: &mut dyn FnMut(gpui::EntityId, &dyn project::ProjectItem)) {
        self.diff_editor.read(cx).for_each_project_item(cx, f);
    }

    fn active_project_path(&self, cx: &App) -> Option<ProjectPath> {
        self.diff_editor.read(cx).active_project_path(cx)
    }

    fn set_nav_history(&mut self, nav_history: ItemNavHistory, _: &mut Window, cx: &mut Context<Self>) {
        let rhs = self.diff_editor.read(cx).rhs_editor().clone();
        rhs.update(cx, |editor, _| {
            editor.set_nav_history(Some(nav_history));
        });
    }

    fn navigate(&mut self, data: Arc<dyn Any + Send>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.diff_editor.update(cx, |editor, cx| editor.navigate(data, window, cx))
    }

    fn added_to_workspace(&mut self, workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Self>) {
        self.diff_editor.update(cx, |editor, cx| editor.added_to_workspace(workspace, window, cx));
    }

    fn can_save(&self, cx: &App) -> bool {
        // The editor handles the new buffer, so delegate to it
        self.diff_editor.read(cx).can_save(cx)
    }

    fn save(
        &mut self,
        options: SaveOptions,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<(), Exception>> {
        // Delegate saving to the editor, which manages the new buffer
        self.diff_editor.update(cx, |editor, cx| editor.save(options, project, window, cx))
    }
}

fn selection_location_text(editor: &Editor, cx: &App) -> Option<String> {
    let buffer = editor.buffer().read(cx);
    let buffer_snapshot = buffer.snapshot(cx);
    let first_selection = editor.selections.disjoint_anchors().first()?;

    let selection_start = first_selection.start.to_point(&buffer_snapshot);
    let selection_end = first_selection.end.to_point(&buffer_snapshot);

    let start_row = selection_start.row;
    let start_column = selection_start.column;
    let end_row = selection_end.row;
    let end_column = selection_end.column;

    let range_text = if start_row == end_row {
        format!("L{}:{}-{}", start_row + 1, start_column + 1, end_column + 1)
    } else {
        format!("L{}:{}-L{}:{}", start_row + 1, start_column + 1, end_row + 1, end_column + 1)
    };

    Some(range_text)
}

impl Render for TextDiffView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.diff_editor.clone()
    }
}
