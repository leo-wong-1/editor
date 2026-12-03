use std::slice;

use multi_buffer::Anchor;
use multi_buffer::MultiBufferOffset;
use multi_buffer::MultiBufferSnapshot;
use multi_buffer::ToOffset as _;
use multi_buffer::ToPoint as _;
use workspace::searchable::Direction;

use super::App;
use super::AppContext as _;
use super::Arc;
use super::BlockProperties;
use super::BufferId;
use super::Context;
use super::CustomBlockId;
use super::Debug;
use super::DiagnosticEntryRef;
use super::DiagnosticSeverity;
use super::Editor;
use super::EditorSnapshot;
use super::Entity;
use super::FxHashSet;
use super::GoToDiagnostic;
use super::GoToDiagnosticSeverityFilter;
use super::GoToPreviousDiagnostic;
use super::INLINE_DIAGNOSTICS_DEBOUNCE;
use super::LanguageRegistry;
use super::LspDataKind;
use super::PULL_DIAGNOSTICS_DEBOUNCE;
use super::Point;
use super::Range;
use super::ResultExt as _;
use super::Selection;
use super::SelectionEffects;
use super::SharedString;
use super::Task;
use super::ToggleDiagnostics;
use super::WeakEntity;
use super::Window;
use super::mem;

pub trait DiagnosticRenderer {
    fn render_group(
        &self,
        diagnostic_group: Vec<DiagnosticEntryRef<'_, Point>>,
        buffer_id: BufferId,
        snapshot: EditorSnapshot,
        editor: WeakEntity<Editor>,
        language_registry: Option<Arc<LanguageRegistry>>,
        cx: &mut App,
    ) -> Vec<BlockProperties<Anchor>>;

    fn render_hover(
        &self,
        diagnostic_group: Vec<DiagnosticEntryRef<'_, Point>>,
        range: Range<Point>,
        buffer_id: BufferId,
        language_registry: Option<Arc<LanguageRegistry>>,
        cx: &mut App,
    ) -> Option<Entity<markdown::Markdown>>;

    fn open_link(&self, editor: &mut Editor, link: SharedString, window: &mut Window, cx: &mut Context<Editor>);
}

pub fn set_diagnostic_renderer(renderer: impl DiagnosticRenderer + 'static, cx: &mut App) {
    cx.set_global(GlobalDiagnosticRenderer(Arc::new(renderer)));
}

pub(super) struct GlobalDiagnosticRenderer(Arc<dyn DiagnosticRenderer>);

impl GlobalDiagnosticRenderer {
    pub(super) fn global(cx: &App) -> Option<Arc<dyn DiagnosticRenderer>> {
        cx.try_global::<Self>().map(|g| Arc::clone(&g.0))
    }
}

impl gpui::Global for GlobalDiagnosticRenderer {}

#[derive(Debug, Clone)]
pub(super) struct InlineDiagnostic {
    pub(super) message: SharedString,
    pub(super) group_id: usize,
    pub(super) is_primary: bool,
    pub(super) start: Point,
    pub(super) severity: lsp_types::DiagnosticSeverity,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct ActiveDiagnosticGroup {
    active_range: Range<Anchor>,
    active_message: language::DiagnosticMessage,
    group_id: usize,
    blocks: FxHashSet<CustomBlockId>,
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ActiveDiagnostic {
    None,
    All,
    Group(ActiveDiagnosticGroup),
}

impl Editor {
    pub(crate) fn go_to_diagnostic(&mut self, action: &GoToDiagnostic, window: &mut Window, cx: &mut Context<Self>) {
        if !self.diagnostics_enabled() {
            return;
        }

        self.go_to_diagnostic_at_cursor(Direction::Next, action.severity, window, cx);
    }

    pub(crate) fn go_to_prev_diagnostic(
        &mut self,
        action: &GoToPreviousDiagnostic,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.diagnostics_enabled() {
            return;
        }

        self.go_to_diagnostic_at_cursor(Direction::Prev, action.severity, window, cx);
    }

    fn diagnostics_before_cursor(
        buffer: &MultiBufferSnapshot,
        cursor: MultiBufferOffset,
        severity: GoToDiagnosticSeverityFilter,
    ) -> impl Iterator<Item = DiagnosticEntryRef<'_, MultiBufferOffset>> {
        buffer
            .diagnostics_in_range(MultiBufferOffset(0)..cursor)
            .filter(move |entry| entry.range.start <= cursor)
            .filter(move |entry| severity.matches(entry.diagnostic.severity))
            .filter(|entry| entry.range.start != entry.range.end)
            .filter(|entry| !entry.diagnostic.is_unnecessary)
    }

    fn diagnostics_after_cursor(
        buffer: &MultiBufferSnapshot,
        cursor: MultiBufferOffset,
        severity: GoToDiagnosticSeverityFilter,
    ) -> impl Iterator<Item = DiagnosticEntryRef<'_, MultiBufferOffset>> {
        buffer
            .diagnostics_in_range(cursor..buffer.len())
            .filter(move |entry| entry.range.start >= cursor)
            .filter(move |entry| severity.matches(entry.diagnostic.severity))
            .filter(|entry| entry.range.start != entry.range.end)
            .filter(|entry| !entry.diagnostic.is_unnecessary)
    }

    /// Attempts to expand the diagnostic at the current cursor position,
    /// updating the cursor position to the diagnostic's start point.
    ///
    /// In case there's no diagnostic at the current cursor position, this will
    /// fallback to finding the next or previous diagnostic instead, depending
    /// on the provided `direction`.
    pub fn go_to_diagnostic_at_cursor(
        &mut self,
        direction: Direction,
        severity: GoToDiagnosticSeverityFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let snapshot = self.display_snapshot(cx);
        let buffer = snapshot.buffer_snapshot();
        let selection = self.selections.newest::<MultiBufferOffset>(&snapshot);

        let before = Self::diagnostics_before_cursor(buffer, selection.start, severity);
        let after = Self::diagnostics_after_cursor(buffer, selection.start, severity);
        let active_group_id = match &self.active_diagnostics {
            ActiveDiagnostic::Group(group) => Some(group.group_id),
            ActiveDiagnostic::None | ActiveDiagnostic::All => None,
        };

        let mut cursor_on_active = false;
        let mut target = None;

        for diagnostic in after.chain(before) {
            let contains_cursor =
                diagnostic.range.contains(&selection.start) || diagnostic.range.end == selection.head();

            if !contains_cursor {
                continue;
            }

            if active_group_id == Some(diagnostic.diagnostic.group_id) {
                cursor_on_active = true;
            } else if target.is_none() {
                target = Some(diagnostic);
            }
        }

        match (target, cursor_on_active) {
            (Some(diagnostic), false) => self.activate_diagnostic(buffer, diagnostic, window, cx),
            _ => self.go_to_diagnostic_in_direction(buffer, &selection, direction, severity, window, cx),
        }
    }

    fn activate_diagnostic(
        &mut self,
        buffer: &MultiBufferSnapshot,
        diagnostic: DiagnosticEntryRef<MultiBufferOffset>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let diagnostic_start = buffer.anchor_after(diagnostic.range.start);
        let Some((buffer_anchor, _)) = buffer.anchor_to_buffer_anchor(diagnostic_start) else {
            return;
        };
        let buffer_id = buffer_anchor.buffer_id;
        let snapshot = self.snapshot(cx);
        if snapshot.intersects_fold(diagnostic.range.start) {
            // lint: expect(module_cycle)
            self.unfold_ranges(slice::from_ref(&diagnostic.range), true, false, cx);
        }
        // lint: expect(module_cycle)
        self.change_selections(SelectionEffects::default(), window, cx, |s| {
            s.select_ranges(vec![diagnostic.range.start..diagnostic.range.start]);
        });
        self.activate_diagnostics(buffer_id, diagnostic, cx);
    }

    fn go_to_diagnostic_in_direction(
        &mut self,
        buffer: &MultiBufferSnapshot,
        selection: &Selection<MultiBufferOffset>,
        direction: Direction,
        severity: GoToDiagnosticSeverityFilter,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active_group_id = match &self.active_diagnostics {
            ActiveDiagnostic::Group(active_group)
                if active_group.active_range.start.to_offset(buffer) == selection.start =>
            {
                Some(active_group.group_id)
            }
            ActiveDiagnostic::None | ActiveDiagnostic::All | ActiveDiagnostic::Group(..) => None,
        };

        let before = Self::diagnostics_before_cursor(buffer, selection.start, severity);
        let after = Self::diagnostics_after_cursor(buffer, selection.start, severity);

        let mut found: Option<DiagnosticEntryRef<MultiBufferOffset>> = None;
        if direction == Direction::Prev {
            'outer: for prev_diagnostics in [before.collect::<Vec<_>>(), after.collect::<Vec<_>>()] {
                for diagnostic in prev_diagnostics.into_iter().rev() {
                    if diagnostic.range.start != selection.start
                        || active_group_id.is_some_and(|active| diagnostic.diagnostic.group_id < active)
                    {
                        found = Some(diagnostic);
                        break 'outer;
                    }
                }
            }
        } else {
            for diagnostic in after.chain(before) {
                if diagnostic.range.start != selection.start
                    || active_group_id.is_some_and(|active| diagnostic.diagnostic.group_id > active)
                {
                    found = Some(diagnostic);
                    break;
                }
            }
        }

        let Some(next_diagnostic) = found else {
            return;
        };

        self.activate_diagnostic(buffer, next_diagnostic, window, cx);
    }

    pub fn set_all_diagnostics_active(&mut self, cx: &mut Context<Self>) {
        if !self.diagnostics_enabled() {
            return;
        }
        self.dismiss_diagnostics(cx);
        self.active_diagnostics = ActiveDiagnostic::All;
    }

    /// Disable inline diagnostics rendering for this editor.
    pub fn disable_inline_diagnostics(&mut self) {
        self.inline_diagnostics_enabled = false;
        self.inline_diagnostics_update = Task::ready(());
        self.inline_diagnostics.clear();
    }

    pub(crate) fn disable_diagnostics(&mut self, cx: &mut Context<Self>) {
        self.diagnostics_enabled = false;
        self.set_max_diagnostics_severity(DiagnosticSeverity::Off, cx);
        self.dismiss_diagnostics(cx);
        self.inline_diagnostics_update = Task::ready(());
        self.inline_diagnostics.clear();
    }

    const fn diagnostics_enabled(&self) -> bool {
        self.diagnostics_enabled && self.lsp_data_enabled()
    }

    pub(crate) const fn inline_diagnostics_enabled(&self) -> bool {
        self.inline_diagnostics_enabled && self.diagnostics_enabled()
    }

    pub fn set_max_diagnostics_severity(&mut self, severity: DiagnosticSeverity, cx: &mut App) {
        self.diagnostics_max_severity = if self.diagnostics_enabled() { severity } else { DiagnosticSeverity::Off };
        self.display_map.update(cx, |display_map, _| {
            display_map.diagnostics_max_severity = self.diagnostics_max_severity;
        });
    }

    pub(crate) fn toggle_diagnostics(&mut self, _: &ToggleDiagnostics, window: &mut Window, cx: &mut Context<Editor>) {
        let diagnostics_enabled =
            self.diagnostics_enabled() && self.diagnostics_max_severity != DiagnosticSeverity::Off;
        self.diagnostics_enabled = !diagnostics_enabled;

        let new_severity = if self.diagnostics_enabled { DiagnosticSeverity::Hint } else { DiagnosticSeverity::Off };
        self.set_max_diagnostics_severity(new_severity, cx);
        if self.diagnostics_enabled {
            self.active_diagnostics = ActiveDiagnostic::None;
            self.refresh_inline_diagnostics(false, window, cx);
        } else {
            self.inline_diagnostics_update = Task::ready(());
            self.inline_diagnostics.clear();
            cx.notify();
        }
    }

    pub(super) fn all_diagnostics_active(&self) -> bool {
        self.active_diagnostics == ActiveDiagnostic::All
    }

    pub(super) const fn active_diagnostic_group_id(&self) -> Option<usize> {
        match &self.active_diagnostics {
            ActiveDiagnostic::Group(group) => Some(group.group_id),
            ActiveDiagnostic::None | ActiveDiagnostic::All => None,
        }
    }

    pub(super) const fn has_active_diagnostic_group(&self) -> bool {
        matches!(self.active_diagnostics, ActiveDiagnostic::Group(_))
    }

    pub(super) fn refresh_active_diagnostics(&mut self, cx: &mut Context<Editor>) {
        if !self.diagnostics_enabled() {
            return;
        }

        if let ActiveDiagnostic::Group(active_diagnostics) = &mut self.active_diagnostics {
            let buffer = self.buffer.read(cx).snapshot(cx);
            let primary_range_start = active_diagnostics.active_range.start.to_offset(&buffer);
            let primary_range_end = active_diagnostics.active_range.end.to_offset(&buffer);
            let is_valid =
                buffer.diagnostics_in_range::<MultiBufferOffset>(primary_range_start..primary_range_end).any(|entry| {
                    entry.diagnostic.is_primary
                        && !entry.range.is_empty()
                        && entry.range.start == primary_range_start
                        && entry.diagnostic.message.rendered_eq(&active_diagnostics.active_message)
                });

            if !is_valid {
                self.dismiss_diagnostics(cx);
            }
        }
    }

    fn activate_diagnostics(
        &mut self,
        buffer_id: BufferId,
        diagnostic: DiagnosticEntryRef<'_, MultiBufferOffset>,
        cx: &mut Context<Self>,
    ) {
        if !self.diagnostics_enabled() || matches!(self.active_diagnostics, ActiveDiagnostic::All) {
            return;
        }
        self.dismiss_diagnostics(cx);
        let buffer = self.buffer.read(cx).snapshot(cx);

        let blocks = if let Some(renderer) = GlobalDiagnosticRenderer::global(cx) {
            let snapshot = self.snapshot(cx);
            let diagnostic_group =
                buffer.diagnostic_group(buffer_id, diagnostic.diagnostic.group_id).collect::<Vec<_>>();

            let language_registry = self.project().map(|project| Arc::clone(project.read(cx).languages()));

            let blocks =
                renderer.render_group(diagnostic_group, buffer_id, snapshot, cx.weak_entity(), language_registry, cx);

            self.display_map.update(cx, |display_map, cx| display_map.insert_blocks(blocks, cx).into_iter().collect())
        } else {
            // Ensure that, even if there's no global renderer set, we still use
            // an empty set of blocks, such that we can record the active group
            // below instead of bailing out.
            FxHashSet::default()
        };

        self.active_diagnostics = ActiveDiagnostic::Group(ActiveDiagnosticGroup {
            active_range: buffer.anchor_before(diagnostic.range.start)..buffer.anchor_after(diagnostic.range.end),
            active_message: diagnostic.diagnostic.message.clone(),
            group_id: diagnostic.diagnostic.group_id,
            blocks,
        });
        cx.notify();
    }

    pub(super) fn dismiss_diagnostics(&mut self, cx: &mut Context<Self>) {
        if matches!(self.active_diagnostics, ActiveDiagnostic::All) {
            return;
        }

        let prev = mem::replace(&mut self.active_diagnostics, ActiveDiagnostic::None);
        if let ActiveDiagnostic::Group(group) = prev {
            self.display_map.update(cx, |display_map, cx| {
                display_map.remove_blocks(group.blocks, cx);
            });
            cx.notify();
        }
    }

    fn refresh_inline_diagnostics(&mut self, debounce: bool, window: &Window, cx: &mut Context<Self>) {
        if !self.inline_diagnostics_enabled() || !self.diagnostics_enabled() {
            self.inline_diagnostics_update = Task::ready(());
            self.inline_diagnostics.clear();
            cx.notify();
            return;
        }

        let debounce = debounce.then_some(INLINE_DIAGNOSTICS_DEBOUNCE);
        self.inline_diagnostics_update = cx.spawn_in(window, async move |editor, cx| {
            if let Some(debounce) = debounce {
                cx.background_executor().timer(debounce).await;
            }
            let Some(snapshot) =
                editor.upgrade().map(|editor| editor.update(cx, |editor, cx| editor.buffer().read(cx).snapshot(cx)))
            else {
                return;
            };

            let new_inline_diagnostics = cx
                .background_spawn(async move {
                    let mut inline_diagnostics = Vec::<(Anchor, InlineDiagnostic)>::new();
                    for diagnostic_entry in snapshot.diagnostics_in_range(MultiBufferOffset(0)..snapshot.len()) {
                        let message = diagnostic_entry
                            .diagnostic
                            .message
                            .as_str()
                            .split_once('\n')
                            .map(|(line, _)| line)
                            .map_or_else(
                                || diagnostic_entry.diagnostic.message.as_shared_string().clone(),
                                SharedString::new,
                            );
                        let start_anchor = snapshot.anchor_before(diagnostic_entry.range.start);
                        let (Ok(i) | Err(i)) =
                            inline_diagnostics.binary_search_by(|(probe, _)| probe.cmp(&start_anchor, &snapshot));
                        inline_diagnostics.insert(
                            i,
                            (
                                start_anchor,
                                InlineDiagnostic {
                                    message,
                                    group_id: diagnostic_entry.diagnostic.group_id,
                                    start: diagnostic_entry.range.start.to_point(&snapshot),
                                    is_primary: diagnostic_entry.diagnostic.is_primary,
                                    severity: diagnostic_entry.diagnostic.severity,
                                },
                            ),
                        );
                    }
                    inline_diagnostics
                })
                .await;

            editor
                .update(cx, |editor, cx| {
                    editor.inline_diagnostics = new_inline_diagnostics;
                    cx.notify();
                })
                .ok();
        });
    }

    pub(super) fn remove_invalid_inline_diagnostics(
        &mut self,
        buffer_ids: &[BufferId],
        buffers_removed: bool,
        snapshot: &MultiBufferSnapshot,
        cx: &mut Context<Self>,
    ) {
        if self.inline_diagnostics.is_empty() {
            return;
        }
        let buffer_ids = buffer_ids.iter().copied().collect::<FxHashSet<BufferId>>();
        let previous_len = self.inline_diagnostics.len();
        self.inline_diagnostics.retain(|(anchor, _)| {
            anchor.buffer_id().is_none_or(|buffer_id| !buffer_ids.contains(&buffer_id))
                || !buffers_removed
                    && anchor
                        .raw_text_anchor()
                        .is_none_or(|text_anchor| snapshot.anchor_in_excerpt(text_anchor).is_some())
        });
        if self.inline_diagnostics.len() != previous_len {
            cx.notify();
        }
    }

    pub(super) fn pull_diagnostics(
        &mut self,
        buffer_id: BufferId,
        _window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        // `ActiveDiagnostic::All` is a special mode where editor's diagnostics are managed by the external view,
        // skip any LSP updates for it.

        if self.active_diagnostics == ActiveDiagnostic::All || !self.diagnostics_enabled() {
            return None;
        }
        let project = self.project()?.downgrade();
        let buffer = self.buffer().read(cx).buffer(buffer_id)?;

        self.spawn_lsp_data_tasks(LspDataKind::PullDiagnostics, Some(buffer_id), vec![buffer], cx, |buffer, cx| {
            let project = project.clone();
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(PULL_DIAGNOSTICS_DEBOUNCE).await;
                if let Ok(task) = project.update(cx, |project, cx| {
                    project.lsp_store().update(cx, |lsp_store, cx| lsp_store.pull_diagnostics_for_buffer(buffer, cx))
                }) {
                    task.await.log_err();
                }
                project
                    .update(cx, |project, cx| {
                        project.lsp_store().update(cx, |lsp_store, cx| {
                            lsp_store.pull_document_diagnostics_for_buffer_edit(buffer_id, cx);
                        });
                    })
                    .log_err();
            })
        });

        Some(())
    }

    pub(super) fn update_diagnostics_state(&mut self, window: &Window, cx: &mut Context<'_, Editor>) {
        if !self.diagnostics_enabled() {
            return;
        }
        self.refresh_active_diagnostics(cx);
        self.refresh_inline_diagnostics(true, window, cx);
        self.scrollbar_marker_state.dirty = true;
        cx.notify();
    }

    pub const fn any_active_diagnostics(&self) -> bool {
        match &self.active_diagnostics {
            ActiveDiagnostic::None => false,
            ActiveDiagnostic::All => true,
            ActiveDiagnostic::Group(_) => true,
        }
    }
}
