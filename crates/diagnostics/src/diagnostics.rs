use crate::diagnostic_renderer::DiagnosticRenderer;
pub mod items;

mod buffer_diagnostics;
mod diagnostic_renderer;

use std::any::Any;
use std::any::TypeId;
use std::cmp;
use std::collections::BTreeSet;
use std::ops::Range;
use std::ops::RangeInclusive;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use buffer_diagnostics::BufferDiagnosticsEditor;
use diagnostic_renderer::DiagnosticBlock;
use diagnostic_renderer::DiagnosticsEditor;
use editor::Editor;
use editor::EditorEvent;
use editor::display_map::BlockPlacement;
use editor::display_map::BlockProperties;
use editor::display_map::BlockStyle;
use editor::display_map::CustomBlockId;
use gpui::AnyElement;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::FocusOutEvent;
use gpui::Focusable;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::SharedString;
use gpui::Styled as _;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui::actions;
use gpui::div;
use language::Buffer;
use language::BufferRow;
use language::BufferSnapshot;
use language::DiagnosticEntry;
use language::DiagnosticEntryRef;
use multi_buffer::Anchor;
use multi_buffer::EXCERPT_CONTEXT_LINES;
use multi_buffer::ExcerptRange;
use multi_buffer::MultiBuffer;
use multi_buffer::PathKey;
use project::DiagnosticSummary;
use project::Project;
use project::ProjectPath;
use project::project_settings::DiagnosticSeverity;
use rope::Point;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use sum_tree::Bias;
use text::BufferId;
use text::OffsetRangeExt as _;
use ui::Color;
use ui::Icon;
use ui::Label;
use ui::LabelCommon as _;
use ui::h_flex;
use ui::v_flex;
use workspace::ItemNavHistory;
use workspace::Workspace;
use workspace::WorkspaceActions;
use workspace::item::Item;
use workspace::item::ItemEvent;
use workspace::item::ItemHandle as _;
use workspace::item::SaveOptions;
use workspace::item::TabContentParams;
use workspace::searchable::SearchableItemHandle;

actions!(
    diagnostics,
    [
        /// Opens the project diagnostics view.
        pub Deploy,
    ]
);

pub fn init(workspace_actions: &mut WorkspaceActions, cx: &mut App) {
    editor::set_diagnostic_renderer(DiagnosticRenderer {}, cx);
    ProjectDiagnosticsEditor::register(workspace_actions);
    BufferDiagnosticsEditor::register(workspace_actions);
}

pub(crate) struct ProjectDiagnosticsEditor {
    project: Entity<Project>,
    focus_handle: FocusHandle,
    editor: Entity<Editor>,
    diagnostics: FxHashMap<BufferId, Vec<DiagnosticEntry<text::Anchor>>>,
    blocks: FxHashMap<BufferId, Vec<CustomBlockId>>,
    summary: DiagnosticSummary,
    multibuffer: Entity<MultiBuffer>,
    paths_to_update: BTreeSet<ProjectPath>,
    update_excerpts_task: Option<Task<Result<()>>>,
    diagnostic_summary_update: Task<()>,
}

impl EventEmitter<EditorEvent> for ProjectDiagnosticsEditor {}

const DIAGNOSTICS_UPDATE_DEBOUNCE: Duration = Duration::from_millis(50);
const DIAGNOSTICS_SUMMARY_UPDATE_DEBOUNCE: Duration = Duration::from_millis(30);

impl Render for ProjectDiagnosticsEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let child = if self.summary.warning_count + self.summary.error_count == 0 && self.editor.read(cx).is_empty(cx) {
            v_flex()
                .key_context("EmptyPane")
                .size_full()
                .gap_1()
                .justify_center()
                .items_center()
                .text_center()
                .bg(theme::theme().colors().editor_background)
                .child(Label::new("No problems in workspace").color(Color::Muted))
        } else {
            div().size_full().child(self.editor.clone())
        };

        div().key_context("Diagnostics").track_focus(&self.focus_handle(cx)).size_full().child(child)
    }
}

#[derive(PartialEq, Eq, Copy, Clone, Debug)]
enum RetainExcerpts {
    All,
    Dirty,
}

impl ProjectDiagnosticsEditor {
    pub(crate) fn register(workspace_actions: &mut WorkspaceActions) {
        workspace_actions.register_action(Self::deploy);
    }

    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    fn new(project_handle: Entity<Project>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        cx.subscribe_in(&project_handle, window, |this, _project, event, window, cx| match event {
            project::Event::DiskBasedDiagnosticsStarted { .. } => {
                cx.notify();
            }
            project::Event::DiskBasedDiagnosticsFinished { language_server_id } => {
                log::debug!("disk based diagnostics finished for server {language_server_id}");
                this.close_diagnosticless_buffers(
                    cx,
                    this.editor.focus_handle(cx).contains_focused(window, cx)
                        || this.focus_handle.contains_focused(window, cx),
                );
            }
            project::Event::DiagnosticsUpdated { language_server_id, paths } => {
                this.paths_to_update.extend(paths.clone());
                this.diagnostic_summary_update = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(DIAGNOSTICS_SUMMARY_UPDATE_DEBOUNCE).await;
                    if let Err(error) = this.update(cx, |this, cx| {
                        this.update_diagnostic_summary(cx);
                    }) {
                        log::error!("{error:#}");
                    }
                });

                log::debug!(
                    "diagnostics updated for server {language_server_id}, \
                    paths {paths:?}. updating excerpts"
                );
                this.update_stale_excerpts(window, cx);
            }
            // lint: expect(wildcard_match) only some variants matter here
            _ => {}
        })
        .detach();

        let focus_handle = cx.focus_handle();
        cx.on_focus_in(&focus_handle, window, Self::focus_in).detach();
        cx.on_focus_out(&focus_handle, window, Self::focus_out).detach();

        let excerpts = cx.new(|_| MultiBuffer::new(language::Capability::ReadWrite));
        let editor = cx.new(|cx| {
            let mut editor = Editor::for_multibuffer(excerpts.clone(), Some(project_handle.clone()), window, cx);
            editor.set_vertical_scroll_margin(5, cx);
            editor.disable_inline_diagnostics();
            editor.set_max_diagnostics_severity(DiagnosticSeverity::Warning, cx);
            editor.set_all_diagnostics_active(cx);
            editor
        });
        cx.subscribe_in(&editor, window, |this, _editor, event: &EditorEvent, window, cx| {
            cx.emit(event.clone());
            match event {
                EditorEvent::Focused => {
                    if this.multibuffer.read(cx).is_empty() {
                        window.focus(&this.focus_handle, cx);
                    }
                }
                EditorEvent::Blurred => this.close_diagnosticless_buffers(cx, false),
                EditorEvent::Saved | EditorEvent::SelectionsChanged { .. } => {
                    this.close_diagnosticless_buffers(cx, true);
                }
                // lint: expect(wildcard_match) only some variants matter here
                _ => {}
            }
        })
        .detach();

        let project = project_handle.read(cx);
        let mut this = Self {
            project: project_handle.clone(),
            summary: project.diagnostic_summary(false, cx),
            diagnostics: FxHashMap::default(),
            blocks: FxHashMap::default(),
            multibuffer: excerpts,
            focus_handle,
            editor,
            paths_to_update: BTreeSet::default(),
            update_excerpts_task: None,
            diagnostic_summary_update: Task::ready(()),
        };
        this.refresh(window, cx);
        this
    }

    /// Closes excerpts of saved buffers with no diagnostics left, keeping those with
    /// selections when `retain_selections` is set.
    fn close_diagnosticless_buffers(&self, cx: &mut Context<Self>, retain_selections: bool) {
        let snapshot = self.editor.update(cx, |editor, cx| editor.display_snapshot(cx));
        let selected_buffers = self.editor.update(cx, |editor, _| {
            editor
                .selections
                .all_anchors(&snapshot)
                .iter()
                .filter_map(|anchor| Some(snapshot.anchor_to_buffer_anchor(anchor.start)?.0.buffer_id))
                .collect::<FxHashSet<_>>()
        });
        let mut buffer_ids = snapshot.excerpts().map(|excerpt| excerpt.context.start.buffer_id).collect::<Vec<_>>();
        buffer_ids.dedup();
        for buffer_id in buffer_ids {
            if retain_selections && selected_buffers.contains(&buffer_id) {
                continue;
            }
            let has_no_blocks = self.blocks.get(&buffer_id).is_none_or(Vec::is_empty);
            if !has_no_blocks {
                continue;
            }
            let Some(buffer) = self.multibuffer.read(cx).buffer(buffer_id) else {
                continue;
            };
            if buffer.read(cx).is_dirty() {
                continue;
            }
            self.multibuffer.update(cx, |b, cx| {
                b.remove_excerpts(&PathKey::for_buffer(&buffer, cx), cx);
            });
        }
    }

    fn update_stale_excerpts(&mut self, window: &Window, cx: &Context<Self>) {
        if self.update_excerpts_task.is_some() {
            return;
        }

        let project_handle = self.project.clone();
        self.update_excerpts_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DIAGNOSTICS_UPDATE_DEBOUNCE).await;
            loop {
                let Some(path) = this.update(cx, |this, cx| {
                    let Some(path) = this.paths_to_update.pop_first() else {
                        this.update_excerpts_task = None;
                        cx.notify();
                        return None;
                    };
                    Some(path)
                })?
                else {
                    break;
                };

                let buffer = match project_handle.update(cx, |project, cx| project.open_buffer(path.clone(), cx)).await
                {
                    Ok(buffer) => Some(buffer),
                    Err(error) => {
                        log::error!("{error:#}");
                        None
                    }
                };
                if let Some(buffer) = buffer {
                    this.update_in(cx, |this, window, cx| {
                        let focused = this.editor.focus_handle(cx).contains_focused(window, cx)
                            || this.focus_handle.contains_focused(window, cx);
                        let retain_excerpts = if focused { RetainExcerpts::All } else { RetainExcerpts::Dirty };
                        this.update_excerpts(buffer, retain_excerpts, window, cx)
                    })?
                    .await?;
                }
            }
            Ok(())
        }));
    }

    fn deploy(workspace: &mut Workspace, _: &Deploy, window: &mut Window, cx: &mut Context<Workspace>) {
        if let Some(existing) = workspace.item_of_type::<ProjectDiagnosticsEditor>(cx) {
            let is_active = workspace.active_item(cx).is_some_and(|item| item.item_id() == existing.item_id());

            workspace.activate_item(&existing, true, !is_active, window, cx);
        } else {
            let diagnostics = cx.new(|cx| ProjectDiagnosticsEditor::new(workspace.project().clone(), window, cx));
            workspace.add_item_to_active_pane(Box::new(diagnostics), None, true, window, cx);
        }
    }

    fn focus_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_handle.is_focused(window) && !self.multibuffer.read(cx).is_empty() {
            self.editor.focus_handle(cx).focus(window, cx);
        }
    }

    fn focus_out(&mut self, _: FocusOutEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus_handle.is_focused(window) && !self.editor.focus_handle(cx).is_focused(window) {
            self.close_diagnosticless_buffers(cx, false);
        }
    }

    /// Clears all diagnostics in this view, and refetches them from the project.
    fn refresh(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.diagnostics.clear();
        self.editor.update(cx, |editor, cx| {
            for (_, block_ids) in self.blocks.drain() {
                editor
                    .display_map
                    .update(cx, |display_map, cx| display_map.remove_blocks(&block_ids.into_iter().collect(), cx));
            }
        });
        self.close_diagnosticless_buffers(cx, false);
        self.project.update(cx, |project, cx| {
            self.paths_to_update = project
                .diagnostic_summaries(false, cx)
                .map(|(project_path, _, _)| project_path)
                .collect::<BTreeSet<_>>();
        });

        self.update_stale_excerpts(window, cx);
    }

    fn diagnostics_are_unchanged(
        &self,
        existing: &[DiagnosticEntry<text::Anchor>],
        new: &[DiagnosticEntryRef<'_, text::Anchor>],
        snapshot: &BufferSnapshot,
    ) -> bool {
        if existing.len() != new.len() {
            return false;
        }
        existing.iter().zip(new.iter()).all(|(existing, new)| {
            existing.diagnostic.severity == new.diagnostic.severity
                && existing.diagnostic.is_primary == new.diagnostic.is_primary
                && existing.range.to_offset(snapshot) == new.range.to_offset(snapshot)
                && existing.diagnostic.message.rendered_eq(&new.diagnostic.message)
        })
    }

    fn update_excerpts(
        &self,
        buffer: Entity<Buffer>,
        retain_excerpts: RetainExcerpts,
        window: &Window,
        cx: &Context<Self>,
    ) -> Task<Result<()>> {
        let was_empty = self.multibuffer.read(cx).is_empty();
        let buffer_snapshot = buffer.read(cx).snapshot();
        let buffer_id = buffer_snapshot.buffer_id();

        let max_severity = lsp_types::DiagnosticSeverity::WARNING;

        cx.spawn_in(window, async move |this, cx| {
            let diagnostics = buffer_snapshot
                .diagnostics_in_range::<_, text::Anchor>(Point::zero()..buffer_snapshot.max_point(), false)
                .collect::<Vec<_>>();

            let unchanged =
                this.update(cx, |this, _| {
                    if this.diagnostics.get(&buffer_id).is_some_and(|existing| {
                        this.diagnostics_are_unchanged(existing, &diagnostics, &buffer_snapshot)
                    }) {
                        return true;
                    }
                    this.diagnostics.insert(buffer_id, diagnostics.iter().map(DiagnosticEntryRef::to_owned).collect());
                    false
                })?;
            if unchanged {
                return Ok(());
            }

            let mut grouped: FxHashMap<usize, Vec<_>> = FxHashMap::default();
            for entry in diagnostics {
                grouped.entry(entry.diagnostic.group_id).or_default().push(DiagnosticEntryRef {
                    range: entry.range.to_point(&buffer_snapshot),
                    diagnostic: entry.diagnostic,
                });
            }
            let mut blocks: Vec<DiagnosticBlock> = Vec::new();

            let diagnostics_toolbar_editor: Arc<dyn DiagnosticsEditor> = Arc::new(this.clone());
            for (_, group) in grouped {
                let group_severity = group.iter().map(|d| d.diagnostic.severity).min();
                if group_severity.is_none_or(|s| s > max_severity) {
                    continue;
                }
                let languages = this.read_with(cx, |t, cx| Arc::clone(t.project.read(cx).languages())).ok();
                let more = cx.update(|_, cx| {
                    DiagnosticRenderer::diagnostic_blocks_for_group(
                        &group,
                        buffer_snapshot.buffer_id(),
                        Some(&diagnostics_toolbar_editor),
                        languages.as_ref(),
                        cx,
                    )
                })?;

                blocks.extend(more);
            }

            let cmp_excerpts =
                |buffer_snapshot: &BufferSnapshot, a: &ExcerptRange<text::Anchor>, b: &ExcerptRange<text::Anchor>| {
                    let context_start = || a.context.start.cmp(&b.context.start, buffer_snapshot);
                    let context_end = || a.context.end.cmp(&b.context.end, buffer_snapshot);
                    let primary_start = || a.primary.start.cmp(&b.primary.start, buffer_snapshot);
                    let primary_end = || a.primary.end.cmp(&b.primary.end, buffer_snapshot);
                    context_start()
                        .then_with(context_end)
                        .then_with(primary_start)
                        .then_with(primary_end)
                        .then(cmp::Ordering::Greater)
                };

            let mut excerpt_ranges: Vec<ExcerptRange<_>> = this.update(cx, |this, cx| {
                this.multibuffer.update(cx, |multi_buffer, cx| {
                    let is_dirty = multi_buffer.buffer(buffer_id).is_none_or(|buffer| buffer.read(cx).is_dirty());
                    match retain_excerpts {
                        RetainExcerpts::Dirty if !is_dirty => Vec::new(),
                        RetainExcerpts::All | RetainExcerpts::Dirty => {
                            let mut excerpts =
                                multi_buffer.snapshot(cx).excerpts_for_buffer(buffer_id).collect::<Vec<_>>();
                            excerpts.sort_by(|a, b| cmp_excerpts(&buffer_snapshot, a, b));
                            excerpts
                        }
                    }
                })
            })?;

            let mut result_blocks = vec![None; excerpt_ranges.len()];
            let context_lines = EXCERPT_CONTEXT_LINES;
            for b in blocks {
                let excerpt_range = context_range_for_entry(b.initial_range.clone(), context_lines, &buffer_snapshot);
                let initial_range = buffer_snapshot.anchor_after(b.initial_range.start)
                    ..buffer_snapshot.anchor_before(b.initial_range.end);
                let excerpt_range = ExcerptRange { context: excerpt_range, primary: initial_range };
                let i = excerpt_ranges
                    .binary_search_by(|probe| cmp_excerpts(&buffer_snapshot, probe, &excerpt_range))
                    .unwrap_or_else(|i| i);
                excerpt_ranges.insert(i, excerpt_range);
                result_blocks.insert(i, Some(b));
            }

            this.update_in(cx, |this, window, cx| {
                if let Some(block_ids) = this.blocks.remove(&buffer_id) {
                    this.editor.update(cx, |editor, cx| {
                        editor.display_map.update(cx, |display_map, cx| {
                            display_map.remove_blocks(&block_ids.into_iter().collect(), cx);
                        });
                    });
                }
                let buffer_snapshot = buffer.read(cx).snapshot();
                let excerpt_ranges: Vec<_> = excerpt_ranges
                    .into_iter()
                    .map(|range| ExcerptRange {
                        context: range.context.to_point(&buffer_snapshot),
                        primary: range.primary.to_point(&buffer_snapshot),
                    })
                    .collect();
                // TODO(cole): maybe should use the nonshrinking API?
                this.multibuffer.update(cx, |multi_buffer, cx| {
                    multi_buffer.set_excerpt_ranges_for_path(
                        &PathKey::for_buffer(&buffer, cx),
                        buffer.clone(),
                        &buffer_snapshot,
                        &excerpt_ranges,
                        cx,
                    )
                });
                let multibuffer_snapshot = this.multibuffer.read(cx).snapshot(cx);
                let anchor_ranges: Vec<Range<Anchor>> = excerpt_ranges
                    .into_iter()
                    .filter_map(|range| {
                        let text_range = buffer_snapshot.anchor_range_inside(range.primary);
                        let start = multibuffer_snapshot.anchor_in_buffer(text_range.start)?;
                        let end = multibuffer_snapshot.anchor_in_buffer(text_range.end)?;
                        Some(start..end)
                    })
                    .collect();

                if was_empty && let Some(anchor_range) = anchor_ranges.first() {
                    let range_to_select = anchor_range.start..anchor_range.start;
                    this.editor.update(cx, |editor, cx| {
                        editor.change_selections(editor::SelectionEffects::default(), window, cx, |s| {
                            s.select_anchor_ranges([range_to_select]);
                        });
                    });
                    if this.focus_handle.is_focused(window) {
                        this.editor.read(cx).focus_handle(cx).focus(window, cx);
                    }
                }

                let editor_blocks = anchor_ranges.into_iter().zip(result_blocks).filter_map(|(anchor, block)| {
                    let block = block?;
                    let editor = this.editor.downgrade();
                    Some(BlockProperties {
                        placement: BlockPlacement::Near(anchor.start),
                        height: Some(1),
                        style: BlockStyle::Flex,
                        render: Arc::new(move |bcx| block.render_block(editor.clone(), bcx)),
                        priority: 1,
                    })
                });

                let block_ids = this.editor.update(cx, |editor, cx| {
                    editor.display_map.update(cx, |display_map, cx| display_map.insert_blocks(editor_blocks, cx))
                });

                this.blocks.insert(buffer_id, block_ids);
                cx.notify();
            })
        })
    }

    fn update_diagnostic_summary(&mut self, cx: &mut Context<Self>) {
        self.summary = self.project.read(cx).diagnostic_summary(false, cx);
        cx.emit(EditorEvent::TitleChanged);
    }
}

impl Focusable for ProjectDiagnosticsEditor {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Item for ProjectDiagnosticsEditor {
    type Event = EditorEvent;

    fn to_item_events(event: &EditorEvent, f: &mut dyn FnMut(ItemEvent)) {
        Editor::to_item_events(event, f);
    }

    fn deactivated(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| editor.deactivated(window, cx));
    }

    fn navigate(&mut self, data: Arc<dyn Any + Send>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.editor.update(cx, |editor, cx| editor.navigate(data, window, cx))
    }

    fn tab_tooltip_text(&self, _: &App) -> Option<SharedString> {
        Some("Project Diagnostics".into())
    }

    fn tab_content_text(&self, _detail: usize, _: &App) -> SharedString {
        "Diagnostics".into()
    }

    fn tab_content(&self, params: TabContentParams, _window: &Window, _: &App) -> AnyElement {
        h_flex()
            .gap_1()
            .when(self.summary.error_count == 0 && self.summary.warning_count == 0, |then| {
                then.child(
                    h_flex()
                        .gap_1()
                        .child(Icon::new(icons::CHECK).color(Color::Success))
                        .child(Label::new("No problems").color(params.text_color())),
                )
            })
            .when(self.summary.error_count > 0, |then| {
                then.child(
                    h_flex()
                        .gap_1()
                        .child(Icon::new(icons::X_CIRCLE).color(Color::Error))
                        .child(Label::new(self.summary.error_count.to_string()).color(params.text_color())),
                )
            })
            .when(self.summary.warning_count > 0, |then| {
                then.child(
                    h_flex()
                        .gap_1()
                        .child(Icon::new(icons::WARNING).color(Color::Warning))
                        .child(Label::new(self.summary.warning_count.to_string()).color(params.text_color())),
                )
            })
            .into_any_element()
    }

    fn for_each_project_item(&self, cx: &App, f: &mut dyn FnMut(gpui::EntityId, &dyn project::ProjectItem)) {
        self.editor.for_each_project_item(cx, f);
    }

    fn active_project_path(&self, cx: &App) -> Option<ProjectPath> {
        self.editor.read(cx).active_project_path(cx)
    }

    fn set_nav_history(&mut self, nav_history: ItemNavHistory, _: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, _| {
            editor.set_nav_history(Some(nav_history));
        });
    }

    fn is_dirty(&self, cx: &App) -> bool {
        self.multibuffer.read(cx).is_dirty(cx)
    }

    fn has_deleted_file(&self, cx: &App) -> bool {
        self.multibuffer.read(cx).has_deleted_file(cx)
    }

    fn has_conflict(&self, cx: &App) -> bool {
        self.multibuffer.read(cx).has_conflict(cx)
    }

    fn can_save(&self, _: &App) -> bool {
        true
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

    fn save_as(
        &mut self,
        _: Entity<Project>,
        _: ProjectPath,
        _window: &mut Window,
        _: &mut Context<Self>,
    ) -> Task<Result<()>> {
        unreachable!()
    }

    fn reload(&mut self, project: Entity<Project>, window: &mut Window, cx: &mut Context<Self>) -> Task<Result<()>> {
        self.editor.reload(project, window, cx)
    }

    fn act_as_type<'a>(
        &'a self,
        type_id: TypeId,
        self_handle: &'a Entity<Self>,
        _: &'a App,
    ) -> Option<gpui::AnyEntity> {
        if type_id == TypeId::of::<Self>() {
            Some(self_handle.clone().into())
        } else if type_id == TypeId::of::<Editor>() {
            Some(self.editor.clone().into())
        } else {
            None
        }
    }

    fn as_searchable(&self, _: &Entity<Self>, _: &App) -> Option<Box<dyn SearchableItemHandle>> {
        Some(Box::new(self.editor.clone()))
    }

    fn added_to_workspace(&mut self, workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |editor, cx| editor.added_to_workspace(workspace, window, cx));
    }
}

impl DiagnosticsEditor for WeakEntity<ProjectDiagnosticsEditor> {
    fn get_diagnostics_for_buffer(&self, buffer_id: BufferId, cx: &App) -> Vec<DiagnosticEntry<text::Anchor>> {
        self.read_with(cx, |project_diagnostics_editor, _cx| {
            project_diagnostics_editor.diagnostics.get(&buffer_id).cloned().unwrap_or_default()
        })
        .unwrap_or_default()
    }
}
const DIAGNOSTIC_EXPANSION_ROW_LIMIT: u32 = 32;

fn context_range_for_entry(range: Range<Point>, context: u32, snapshot: &BufferSnapshot) -> Range<text::Anchor> {
    let expanded_range = enclosing_rows(range.clone(), DIAGNOSTIC_EXPANSION_ROW_LIMIT, snapshot);
    let row_range = expanded_range.unwrap_or(range.start.row..=range.end.row);
    let row_count = row_range.end().saturating_sub(*row_range.start()) + 1;
    let target_row_count = context.saturating_mul(2).saturating_add(1);
    let row_range = if let Some(rows_to_add) = target_row_count.checked_sub(row_count) {
        let rows_before = rows_to_add.div_ceil(2);
        let rows_after = rows_to_add / 2;
        row_range.start().saturating_sub(rows_before)..=row_range.end().saturating_add(rows_after)
    } else {
        row_range
    };
    let range = Range {
        start: Point::new(*row_range.start(), 0),
        end: snapshot.clip_point(Point::new(*row_range.end(), u32::MAX), Bias::Left),
    };
    snapshot.anchor_after(range.start)..snapshot.anchor_before(range.end)
}

/// The rows of the largest token or bracket pair around `input_range` that spans fewer than `max_row_count` rows.
fn enclosing_rows(
    input_range: Range<Point>,
    max_row_count: u32,
    snapshot: &BufferSnapshot,
) -> Option<RangeInclusive<BufferRow>> {
    let mut range = snapshot.point_to_offset(snapshot.clip_point(input_range.start, Bias::Right))
        ..snapshot.point_to_offset(snapshot.clip_point(input_range.end, Bias::Left));
    let mut rows = None;
    while let Some(enclosing) = snapshot.enclosing_range(range) {
        let start_row = snapshot.offset_to_point(enclosing.start).row;
        let end_row = snapshot.offset_to_point(enclosing.end).row;
        if end_row - start_row >= max_row_count {
            break;
        }
        rows = Some(start_row..=end_row);
        range = enclosing;
    }
    rows
}
