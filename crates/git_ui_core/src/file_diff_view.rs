//! FileDiffView provides a UI for displaying differences between two buffers.

use std::any::Any;
use std::any::TypeId;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use buffer_diff::BufferDiff;
use editor::DiffViewStyle;
use editor::Editor;
use editor::EditorEvent;
use editor::HiddenUnstagedDiffHunkRenderer;
use editor::SplittableEditor;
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
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui_shared_string::SharedString;
use icons::IconName;
use language::Buffer;
use multi_buffer::MultiBuffer;
use project::Project;
use project::ProjectPath;
use rope::Point;
use ui::Color;
use ui::Icon;
use util::paths::PathExt as _;
use workspace::Item;
use workspace::ItemHandle as _;
use workspace::ItemNavHistory;
use workspace::Workspace;
use workspace::item::ItemEvent;
use workspace::item::SaveOptions;
use workspace::searchable::SearchableItemHandle;

pub struct FileDiffView {
    editor: Entity<SplittableEditor>,
    old_buffer: Entity<Buffer>,
    new_buffer: Entity<Buffer>,
    buffer_changes_tx: watch::Sender<()>,
    _recalculate_diff_task: Task<Result<()>>,
}

const RECALCULATE_DIFF_DEBOUNCE: Duration = Duration::from_millis(250);

impl FileDiffView {
    pub fn open(
        old_path: PathBuf,
        new_path: PathBuf,
        target_position: Option<Point>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Entity<Self>>> {
        window.spawn(cx, async move |cx| {
            let project = workspace.update(cx, |workspace, _| workspace.project().clone())?;
            let old_buffer = project.update(cx, |project, cx| project.open_local_buffer(&old_path, cx)).await?;
            let new_buffer = project.update(cx, |project, cx| project.open_local_buffer(&new_path, cx)).await?;

            let buffer_diff = build_buffer_diff(&old_buffer, &new_buffer, cx).await?;

            workspace.update_in(cx, |workspace, window, cx| {
                let workspace_entity = cx.entity();
                let diff_view = cx.new(|cx| {
                    FileDiffView::new(
                        old_buffer,
                        new_buffer,
                        buffer_diff,
                        project.clone(),
                        workspace_entity,
                        window,
                        cx,
                    )
                });

                let pane = workspace.active_pane();
                pane.update(cx, |pane, cx| {
                    pane.add_item(Box::new(diff_view.clone()), true, true, None, window, cx);
                });

                if let Some(target_position) = target_position {
                    let (new_buffer, rhs_editor) = {
                        let diff_view = diff_view.read(cx);
                        (diff_view.new_buffer.clone(), diff_view.editor.read(cx).rhs_editor().clone())
                    };
                    let point = new_buffer
                        .read(cx)
                        .snapshot()
                        .point_from_external_input(target_position.row, target_position.column);
                    rhs_editor.update(cx, |editor, cx| {
                        editor.go_to_singleton_buffer_point(point, window, cx);
                    });
                }

                diff_view
            })
        })
    }

    fn new(
        old_buffer: Entity<Buffer>,
        new_buffer: Entity<Buffer>,
        diff: Entity<BufferDiff>,
        project: Entity<Project>,
        workspace: Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let multibuffer = cx.new(|cx| {
            let mut multibuffer = MultiBuffer::singleton(new_buffer.clone(), cx);
            multibuffer.add_diff(diff.clone(), cx);
            multibuffer
        });
        let editor = cx.new(|cx| {
            let splittable = SplittableEditor::new(
                DiffViewStyle::global(cx),
                multibuffer.clone(),
                project.clone(),
                workspace,
                window,
                cx,
            );
            splittable.set_diff_hunk_renderer(Some(Arc::new(HiddenUnstagedDiffHunkRenderer)), cx);
            splittable
        });

        let (buffer_changes_tx, mut buffer_changes_rx) = watch::channel(());

        // The buffers' languages may load after the diff was built, e.g. when
        // opening the view on startup via `ed --diff`. Propagate them to the
        // base text buffer, which the split view's left-hand side displays.
        cx.subscribe(&new_buffer, {
            let base_text_buffer = diff.read(cx).base_text_buffer().downgrade();
            move |_, buffer, event, cx| {
                if let language::BufferEvent::LanguageChanged(_) = event {
                    let language = buffer.read(cx).language().cloned();
                    base_text_buffer
                        .update(cx, |base_text_buffer, cx| {
                            base_text_buffer.set_language(language, cx);
                        })
                        .ok();
                }
            }
        })
        .detach();

        for buffer in [&old_buffer, &new_buffer] {
            cx.subscribe(buffer, move |this, _, event, _| match event {
                language::BufferEvent::Edited
                | language::BufferEvent::LanguageChanged(_)
                | language::BufferEvent::Reparsed => {
                    this.buffer_changes_tx.send(()).ok();
                }
                // lint: expect(wildcard_match) only some variants matter here
                _ => {}
            })
            .detach();
        }

        Self {
            editor,
            buffer_changes_tx,
            old_buffer,
            new_buffer,
            _recalculate_diff_task: cx.spawn(async move |this, cx| {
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
                    let (old_snapshot, new_snapshot) = this.update(cx, |this, cx| {
                        (this.old_buffer.read(cx).snapshot(), this.new_buffer.read(cx).snapshot())
                    })?;
                    diff.update(cx, |diff, cx| {
                        diff.set_base_text(Some(old_snapshot.text().as_str().into()), new_snapshot.text.clone(), cx)
                    })
                    .await;
                    log::trace!("finish recalculating");
                }
                Ok(())
            }),
        }
    }
}

pub async fn build_buffer_diff(
    old_buffer: &Entity<Buffer>,
    new_buffer: &Entity<Buffer>,
    cx: &mut AsyncApp,
) -> Result<Entity<BufferDiff>> {
    let old_buffer_snapshot = old_buffer.read_with(cx, |buffer, _| buffer.snapshot());
    let new_buffer_snapshot = new_buffer.read_with(cx, |buffer, _| buffer.snapshot());
    let language_registry = new_buffer.read_with(cx, |buffer, _| buffer.language_registry());

    let diff = cx.new(|cx| {
        let mut diff =
            BufferDiff::new(&new_buffer_snapshot.text, new_buffer_snapshot.language().cloned(), language_registry, cx);
        diff.set_operations(Arc::new(buffer_diff::RestoreDiffOperations));
        diff
    });

    diff.update(cx, |diff, cx| {
        diff.set_base_text(Some(old_buffer_snapshot.text().into()), new_buffer_snapshot.text.clone(), cx)
    })
    .await;

    Ok(diff)
}

impl EventEmitter<EditorEvent> for FileDiffView {}

impl Focusable for FileDiffView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.focus_handle(cx)
    }
}

impl Item for FileDiffView {
    type Event = EditorEvent;

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<Icon> {
        Some(Icon::new(IconName::Diff).color(Color::Muted))
    }

    fn tab_content_text(&self, _detail: usize, cx: &App) -> SharedString {
        let title_text = |buffer: &Entity<Buffer>| {
            buffer
                .read(cx)
                .file()
                .and_then(|file| Some(file.full_path(cx).file_name()?.to_string_lossy().to_string()))
                .unwrap_or_else(|| MultiBuffer::DEFAULT_TITLE.into())
        };
        let old_filename = title_text(&self.old_buffer);
        let new_filename = title_text(&self.new_buffer);

        format!("{old_filename} ↔ {new_filename}").into()
    }

    fn tab_tooltip_text(&self, cx: &App) -> Option<SharedString> {
        let path = |buffer: &Entity<Buffer>| {
            buffer.read(cx).file().map_or_else(
                || MultiBuffer::DEFAULT_TITLE.into(),
                |file| file.full_path(cx).compact().to_string_lossy().into_owned(),
            )
        };
        let old_path = path(&self.old_buffer);
        let new_path = path(&self.new_buffer);

        Some(format!("{old_path} ↔ {new_path}").into())
    }

    fn to_item_events(event: &EditorEvent, f: &mut dyn FnMut(ItemEvent)) {
        Editor::to_item_events(event, f);
    }

    fn deactivated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.deactivated(window, cx);
    }

    fn act_as_type<'a>(
        &'a self,
        type_id: TypeId,
        self_handle: &'a Entity<Self>,
        cx: &'a App,
    ) -> Option<gpui::AnyEntity> {
        if type_id == TypeId::of::<Self>() {
            Some(self_handle.clone().into())
        } else {
            self.editor.act_as_type(type_id, cx)
        }
    }

    fn as_searchable(&self, _: &Entity<Self>, _: &App) -> Option<Box<dyn SearchableItemHandle>> {
        Some(Box::new(self.editor.clone()))
    }

    fn for_each_project_item(&self, cx: &App, f: &mut dyn FnMut(gpui::EntityId, &dyn project::ProjectItem)) {
        self.editor.for_each_project_item(cx, f);
    }

    fn active_project_path(&self, cx: &App) -> Option<ProjectPath> {
        self.editor.read(cx).active_project_path(cx)
    }

    fn set_nav_history(&mut self, nav_history: ItemNavHistory, _: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| {
            editor.rhs_editor().update(cx, |editor, _| {
                editor.set_nav_history(Some(nav_history));
            });
        });
    }

    fn navigate(&mut self, data: Arc<dyn Any + Send>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.editor
            .update(cx, |editor, cx| editor.rhs_editor().update(cx, |editor, cx| editor.navigate(data, window, cx)))
    }

    fn added_to_workspace(&mut self, workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| {
            editor.rhs_editor().update(cx, |editor, cx| editor.added_to_workspace(workspace, window, cx));
        });
    }

    fn can_save(&self, cx: &App) -> bool {
        self.editor.read(cx).rhs_editor().read(cx).can_save(cx)
    }

    fn save(
        &mut self,
        options: SaveOptions,
        project: Entity<Project>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        self.editor.save(options, project, window, cx)
    }
}

impl Render for FileDiffView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.editor.clone()
    }
}
