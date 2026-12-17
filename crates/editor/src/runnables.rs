use std::collections::BTreeMap;
use std::ops::Range;
use std::ops::RangeInclusive;
use std::sync::Arc;

use actions::editor::CodeActionSource;
use actions::editor::ToggleCodeActions;
use clock::Global;
use gpui::App;
use gpui::AppContext as _;
use gpui::ClickEvent;
use gpui::Context;
use gpui::Entity;
use gpui::Focusable as _;
use gpui::MouseButton;
use gpui::Task;
use gpui::Window;
use language::Buffer;
use language::BufferRow;
use lsp::LanguageServerName;
use multi_buffer::Anchor;
use multi_buffer::MultiBufferRow;
use multi_buffer::ToPoint as _;
use project::Project;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use smallvec::SmallVec;
use sum_tree::Bias;
use task::RunnableTag;
use task::SpawnInTerminal;
use text::BufferId;
use text::ToPoint as _;
use ui::Clickable as _;
use ui::Color;
use ui::IconButton;
use ui::IconSize;
use ui::Toggleable as _;
use workspace::tasks::ScheduledTaskResult;

use crate::Editor;
use crate::EditorStyle;
use crate::UPDATE_DEBOUNCE;
use crate::display_map::DisplayPoint;
use crate::display_map::DisplayRow;
use crate::display_map::DisplaySnapshot;
use crate::display_map::ToDisplayPoint as _;

#[derive(Debug)]
pub(super) struct RunnableData {
    runnables: FxHashMap<BufferId, (Global, BTreeMap<BufferRow, RunnableTasks>)>,
    task_statuses: FxHashMap<(BufferId, BufferRow), RunnableTaskStatus>,
    invalidate_buffer_data: FxHashSet<BufferId>,
    /// Singleton editors only: the buffer version the cached runnables are for.
    queried_version: Option<Global>,
    runnables_update_task: Task<()>,
}

impl RunnableData {
    pub(crate) fn new() -> Self {
        Self {
            runnables: FxHashMap::default(),
            task_statuses: FxHashMap::default(),
            invalidate_buffer_data: FxHashSet::default(),
            queried_version: None,
            runnables_update_task: Task::ready(()),
        }
    }

    pub(crate) fn runnables(&self, (buffer_id, buffer_row): (BufferId, BufferRow)) -> Option<&RunnableTasks> {
        self.runnables.get(&buffer_id)?.1.get(&buffer_row)
    }

    fn is_empty(&self) -> bool {
        self.runnables.values().all(|(_, tasks)| tasks.is_empty())
    }

    /// The runnables in `rows` of a buffer at `version`. Stored rows match only the version they
    /// were computed at, so a changed buffer yields all of its runnables, once per `scanned`.
    fn runnables_in_rows<'a>(
        &'a self,
        buffer_id: BufferId,
        version: &Global,
        rows: RangeInclusive<BufferRow>,
        scanned: &mut FxHashSet<BufferId>,
    ) -> impl Iterator<Item = &'a RunnableTasks> + use<'a> {
        let entry = self.runnables.get(&buffer_id);
        let rows = match entry {
            Some((stored, _)) if version != stored => scanned.insert(buffer_id).then_some(0..=BufferRow::MAX),
            _ => Some(rows),
        };
        entry.zip(rows).into_iter().flat_map(|((_, tasks), rows)| tasks.range(rows).map(|(_, tasks)| tasks))
    }

    /// Stores tasks for a row computed at `version`. A buffer's rows share one version, so rows
    /// from an older version give way and rows older than the stored ones are dropped.
    fn insert(&mut self, buffer_id: BufferId, version: &Global, row: BufferRow, new_tasks: RunnableTasks) {
        let (stored, tasks) = self.runnables.entry(buffer_id).or_default();
        if stored.changed_since(version) {
            return;
        }
        if stored != version {
            tasks.clear();
            stored.clone_from(version);
        }
        tasks.insert(row, new_tasks);
    }

    fn task_status(&self, (buffer_id, buffer_row): (BufferId, BufferRow)) -> Option<RunnableTaskStatus> {
        self.task_statuses.get(&(buffer_id, buffer_row)).copied()
    }

    fn set_task_status(&mut self, (buffer_id, buffer_row): (BufferId, BufferRow), status: RunnableTaskStatus) {
        self.task_statuses.insert((buffer_id, buffer_row), status);
    }

    fn clear_task_status(&mut self, (buffer_id, buffer_row): (BufferId, BufferRow)) {
        self.task_statuses.remove(&(buffer_id, buffer_row));
    }

    fn has_cached(&self, buffer_id: BufferId, version: &Global) -> bool {
        self.runnables.get(&buffer_id).is_some_and(|(cached_version, _)| !version.changed_since(cached_version))
    }

    /// Whether the last query ran at `version`.
    fn covers(&self, version: &Global) -> bool {
        self.queried_version.as_ref().is_some_and(|queried| !version.changed_since(queried))
    }
}

/// Whether `language`'s runnables come from its language server rather than a scan of the text.
fn has_lsp_runnables(language: &Arc<language::Language>) -> bool {
    language.context_provider().is_some_and(|provider| provider.lsp_task_source().is_some())
}

/// The runnables `language` finds in `snapshot`, by buffer row.
fn scan_runnables(
    language: &Arc<language::Language>,
    snapshot: &text::BufferSnapshot,
) -> Vec<(BufferRow, text::Anchor, u32, RunnableSource)> {
    let Some(provider) = language.context_provider() else {
        return Vec::new();
    };
    provider
        .find_runnables(&snapshot.text())
        .into_iter()
        .filter(|found| !found.tags.is_empty())
        .map(|found| {
            let point = snapshot.offset_to_point(found.offset);
            let source = RunnableSource::Syntax {
                language: Arc::clone(language),
                tags: found.tags,
                captures: found.captures,
                symbol: found.symbol,
            };
            (point.row, snapshot.anchor_before(found.offset), point.column, source)
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunnableTaskStatus {
    Running,
    Passed,
    Failed,
}

impl From<ScheduledTaskResult> for RunnableTaskStatus {
    fn from(result: ScheduledTaskResult) -> Self {
        match result {
            ScheduledTaskResult::Success => Self::Passed,
            ScheduledTaskResult::Failure | ScheduledTaskResult::SpawnFailed | ScheduledTaskResult::Cancelled => {
                Self::Failed
            }
        }
    }
}

#[derive(Clone, Debug)]
enum RunnableSource {
    /// Tasks the language server already built.
    Lsp(Vec<SpawnInTerminal>),
    /// A runnable its language found in the text; the language builds the tasks when the icon is clicked.
    Syntax {
        language: Arc<language::Language>,
        tags: SmallVec<[RunnableTag; 1]>,
        captures: FxHashMap<String, String>,
        symbol: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct RunnableTasks {
    source: RunnableSource,
    offset: Anchor,
    /// Column of the runnable on its row.
    pub(crate) column: u32,
}

#[derive(Clone)]
pub(crate) struct ResolvedTasks {
    pub(crate) tasks: Vec<SpawnInTerminal>,
    pub(crate) position: Anchor,
}

impl Editor {
    pub(crate) fn refresh_runnables(
        &mut self,
        invalidate_buffer_data: Option<BufferId>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.mode().is_full() || !self.enable_runnables {
            self.clear_runnables(None);
            return;
        }
        if let Some(buffer) = self.buffer().read(cx).as_singleton() {
            let buffer_read = buffer.read(cx);
            if buffer_read.file().is_none() {
                self.clear_runnables(None);
                return;
            }
            let buffer_id = buffer_read.buffer_id();
            let version = buffer_read.version();
            if invalidate_buffer_data != Some(buffer_id) && self.runnables.covers(&version) {
                return;
            }
        }
        if let Some(buffer_id) = invalidate_buffer_data {
            self.runnables.invalidate_buffer_data.insert(buffer_id);
        }

        let project = self.project().map(Entity::downgrade);
        let lsp_task_sources = self.lsp_task_sources(true, invalidate_buffer_data.is_none(), cx);
        self.runnables.runnables_update_task = cx.spawn_in(window, async move |editor, cx| {
            cx.background_executor().timer(UPDATE_DEBOUNCE).await;
            let Some(project) = project.and_then(|p| p.upgrade()) else {
                return;
            };

            let lsp_tasks = if lsp_task_sources.is_empty() {
                Vec::new()
            } else {
                let Ok(lsp_tasks) = cx.update(|_, cx| crate::lsp_tasks(project.clone(), &lsp_task_sources, None, cx))
                else {
                    return;
                };
                lsp_tasks.await
            };
            // Each language has one source of runnables: its language server when it
            // provides them, else a scan of the buffer's text.
            let Some((queried_version, to_scan)) = editor
                .update(cx, |editor, cx| {
                    let queried_version =
                        editor.buffer().read(cx).as_singleton().map(|buffer| buffer.read(cx).version());
                    let to_scan = editor
                        .visible_buffers(cx)
                        .into_iter()
                        .filter_map(|buffer| {
                            let buffer = buffer.read(cx);
                            let language = buffer.language().filter(|language| !has_lsp_runnables(language))?;
                            let file_name = buffer.file()?.file_name(cx);
                            if !language.context_provider()?.scans_file(file_name) {
                                return None;
                            }
                            (!editor.runnables.has_cached(buffer.buffer_id(), &buffer.version())
                                || editor.runnables.invalidate_buffer_data.contains(&buffer.buffer_id()))
                            .then(|| (Arc::clone(language), buffer.text_snapshot()))
                        })
                        .collect::<Vec<_>>();
                    (queried_version, to_scan)
                })
                .ok()
            else {
                return;
            };
            let scanned = cx
                .background_spawn(async move {
                    to_scan
                        .into_iter()
                        .map(|(language, snapshot)| {
                            (snapshot.buffer_id(), snapshot.version().clone(), scan_runnables(&language, &snapshot))
                        })
                        .collect::<Vec<_>>()
                })
                .await;

            let Ok(multi_buffer_snapshot) = editor.update(cx, |editor, cx| editor.buffer().read(cx).snapshot(cx))
            else {
                return;
            };
            let Ok(lsp_tasks_by_rows) = cx.update(|_, cx| {
                lsp_tasks.into_iter().fold(FxHashMap::default(), |mut acc, (location, task)| {
                    let buffer_snapshot = location.target.buffer.read(cx).snapshot();
                    if let Some(offset) = multi_buffer_snapshot.anchor_in_excerpt(location.target.range.start) {
                        let start = location.target.range.start.to_point(&buffer_snapshot);
                        let (_, tasks) = acc.entry((buffer_snapshot.buffer_id(), start.row)).or_insert_with(|| {
                            (
                                buffer_snapshot.version().clone(),
                                RunnableTasks { source: RunnableSource::Lsp(Vec::new()), offset, column: start.column },
                            )
                        });
                        if let RunnableSource::Lsp(tasks) = &mut tasks.source {
                            tasks.push(task);
                        }
                    }
                    acc
                })
            }) else {
                return;
            };

            let rows = scanned
                .iter()
                .flat_map(|(buffer_id, version, found)| found.iter().map(move |found| (*buffer_id, version, found)))
                .filter_map(|(buffer_id, version, (row, anchor, column, source))| {
                    let offset = multi_buffer_snapshot.anchor_in_excerpt(*anchor)?;
                    Some((
                        (buffer_id, *row),
                        (version.clone(), RunnableTasks { source: source.clone(), offset, column: *column }),
                    ))
                })
                .collect::<Vec<_>>();
            editor
                .update(cx, |editor, cx| {
                    for buffer_id in std::mem::take(&mut editor.runnables.invalidate_buffer_data) {
                        editor.clear_runnables(Some(buffer_id));
                    }
                    // A scanned buffer's rows are replaced whole, so runnables that are gone go too.
                    for (buffer_id, version, _) in scanned {
                        editor.runnables.runnables.insert(buffer_id, (version, BTreeMap::new()));
                    }
                    editor.runnables.queried_version = queried_version;

                    // Each language has one source, so syntax and LSP rows never collide.
                    for ((buffer_id, row), (version, new_tasks)) in rows.into_iter().chain(lsp_tasks_by_rows) {
                        if editor.buffer().read(cx).buffer(buffer_id).is_some() {
                            editor.runnables.insert(buffer_id, &version, row, new_tasks);
                        }
                    }
                })
                .ok();
        });
    }

    /// Fetches runnables again for the buffers whose language server provides them.
    pub(crate) fn refresh_lsp_runnables(&mut self, window: &Window, cx: &mut Context<Self>) {
        let buffer_ids = self.lsp_task_sources(true, false, cx).into_values().flatten().collect::<Vec<_>>();
        for buffer_id in buffer_ids {
            self.refresh_runnables(Some(buffer_id), window, cx);
        }
    }

    pub(crate) fn clear_runnables(&mut self, for_buffer: Option<BufferId>) {
        if let Some(buffer_id) = for_buffer {
            self.runnables.runnables.remove(&buffer_id);
            self.runnables.task_statuses.retain(|(status_buffer_id, _), _| *status_buffer_id != buffer_id);
        } else {
            self.runnables.runnables.clear();
            self.runnables.task_statuses.clear();
        }
        self.runnables.invalidate_buffer_data.clear();
        self.runnables.queried_version = None;
        self.runnables.runnables_update_task = Task::ready(());
    }

    pub(crate) fn runnable_task_status(
        &self,
        buffer_id: BufferId,
        buffer_row: BufferRow,
    ) -> Option<RunnableTaskStatus> {
        self.runnables.task_status((buffer_id, buffer_row))
    }

    pub(crate) fn set_runnable_task_status(
        &mut self,
        buffer_id: BufferId,
        buffer_row: BufferRow,
        status: RunnableTaskStatus,
        cx: &mut Context<Self>,
    ) {
        self.runnables.set_task_status((buffer_id, buffer_row), status);
        cx.notify();
    }

    pub(crate) fn clear_runnable_task_status(
        &mut self,
        buffer_id: BufferId,
        buffer_row: BufferRow,
        cx: &mut Context<Self>,
    ) {
        self.runnables.clear_task_status((buffer_id, buffer_row));
        cx.notify();
    }

    pub(crate) fn runnable_task_key_for_display_row(
        &self,
        display_row: DisplayRow,
        cx: &mut Context<Self>,
    ) -> Option<(BufferId, BufferRow)> {
        let snapshot = self.snapshot(cx);
        let multibuffer_row = MultiBufferRow(DisplayPoint::new(display_row, 0).to_point(&snapshot).row);
        let (buffer_snapshot, range) = snapshot.buffer_snapshot().buffer_line_for_row(multibuffer_row)?;
        Some((buffer_snapshot.buffer_id(), range.start.row))
    }

    fn lsp_task_sources(
        &self,
        visible_only: bool,
        skip_cached: bool,
        cx: &mut Context<Self>,
    ) -> FxHashMap<LanguageServerName, Vec<BufferId>> {
        if !self.lsp_data_enabled() {
            return FxHashMap::default();
        }
        let buffers = if visible_only {
            self.visible_buffers(cx)
                .into_iter()
                .filter(|buffer| self.is_lsp_relevant(buffer.read(cx).file(), cx))
                .collect()
        } else {
            self.buffer().read(cx).all_buffers()
        };

        buffers
            .into_iter()
            .filter_map(|buffer| {
                let lsp_tasks_source = buffer.read(cx).language()?.context_provider()?.lsp_task_source()?;
                let buffer_id = buffer.read(cx).buffer_id();
                if skip_cached && self.runnables.has_cached(buffer_id, &buffer.read(cx).version()) {
                    None
                } else {
                    Some((lsp_tasks_source, buffer_id))
                }
            })
            .fold(FxHashMap::default(), |mut acc, (lsp_task_source, buffer_id)| {
                acc.entry(lsp_task_source).or_insert_with(Vec::new).push(buffer_id);
                acc
            })
    }

    pub(crate) fn render_run_indicator(
        &self,
        _style: &EditorStyle,
        is_active: bool,
        task_status: Option<RunnableTaskStatus>,
        row: DisplayRow,
        cx: &Context<Self>,
    ) -> IconButton {
        let (icon, color) = match task_status {
            Some(RunnableTaskStatus::Running) => (icons::PLAY_OUTLINED, Color::Accent),
            Some(RunnableTaskStatus::Passed) => (icons::CHECK, Color::Success),
            Some(RunnableTaskStatus::Failed) => (icons::X_CIRCLE, Color::Error),
            None => (icons::PLAY_OUTLINED, Color::Muted),
        };

        IconButton::new(("run_indicator", row.0 as usize), icon)
            .shape(ui::IconButtonShape::Square)
            .icon_size(IconSize::XSmall)
            .icon_color(color)
            .toggle_state(is_active)
            .on_click(cx.listener(move |editor, e: &ClickEvent, window, cx| {
                let quick_launch = match e {
                    ClickEvent::Keyboard(_) => true,
                    ClickEvent::Mouse(e) => e.down.button == MouseButton::Left,
                };

                window.focus(&editor.focus_handle(cx), cx);
                // lint: expect(module_cycle)
                editor.toggle_code_actions(
                    &ToggleCodeActions { deployed_from: Some(CodeActionSource::RunMenu(row.0)), quick_launch },
                    window,
                    cx,
                );
            }))
            .on_right_click(cx.listener(move |editor, event: &ClickEvent, window, cx| {
                editor.set_gutter_context_menu(row, None, event.position(), window, cx);
            }))
    }

    pub(super) fn active_run_indicators(
        &self,
        range: Range<DisplayRow>,
        snapshot: &DisplaySnapshot,
        cx: &App,
    ) -> FxHashSet<DisplayRow> {
        if self.runnables.is_empty() {
            return FxHashSet::default();
        }
        let offset_range_start = snapshot.display_point_to_point(DisplayPoint::new(range.start, 0), Bias::Left);

        let offset_range_end = snapshot.display_point_to_point(DisplayPoint::new(range.end, 0), Bias::Right);

        let mut scanned = FxHashSet::default();
        snapshot
            .buffer_snapshot()
            .range_to_buffer_ranges(offset_range_start..offset_range_end)
            .into_iter()
            .flat_map(|(buffer, buffer_range, _)| {
                let rows =
                    buffer.offset_to_point(buffer_range.start.0).row..=buffer.offset_to_point(buffer_range.end.0).row;
                self.runnables.runnables_in_rows(buffer.buffer_id(), buffer.version(), rows, &mut scanned)
            })
            .filter_map(|tasks| {
                let multibuffer_point = tasks.offset.to_point(snapshot.buffer_snapshot());
                if multibuffer_point < offset_range_start || multibuffer_point > offset_range_end {
                    return None;
                }
                let multibuffer_row = MultiBufferRow(multibuffer_point.row);
                let buffer_folded = snapshot
                    .buffer_snapshot()
                    .buffer_line_for_row(multibuffer_row)
                    .map(|(buffer_snapshot, _)| buffer_snapshot.buffer_id())
                    .is_some_and(|buffer_id| self.is_buffer_folded(buffer_id, cx));
                if buffer_folded {
                    return None;
                }

                if snapshot.is_line_folded(multibuffer_row) {
                    // Skip folded indicators, unless it's the starting line of a fold.
                    if multibuffer_row
                        .0
                        .checked_sub(1)
                        .is_some_and(|previous_row| snapshot.is_line_folded(MultiBufferRow(previous_row)))
                    {
                        return None;
                    }
                }

                let display_row = multibuffer_point.to_display_point(snapshot).row();
                Some(display_row)
            })
            .collect()
    }

    /// The tasks a runnable offers, built by its language for one it found itself.
    pub(super) fn runnable_tasks(
        project: &Entity<Project>,
        buffer: &Entity<Buffer>,
        tasks: &RunnableTasks,
        cx: &App,
    ) -> Task<Vec<SpawnInTerminal>> {
        match &tasks.source {
            RunnableSource::Lsp(tasks) => Task::ready(tasks.clone()),
            RunnableSource::Syntax { language, tags, captures, symbol } => {
                project.read(cx).language_runnables(buffer, language, tags, captures, symbol.clone(), cx)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RunWords;

    impl language::ContextProvider for RunWords {
        fn find_runnables(&self, source: &str) -> Vec<language::FoundRunnable> {
            source
                .match_indices("run")
                .map(|(offset, _)| language::FoundRunnable::new(offset, "word").symbol("s"))
                .collect()
        }
    }

    #[test]
    fn scan_runnables_places_what_the_language_finds() {
        let language = |provider| {
            let registry = language::LanguageRegistry::new();
            registry.register_language(language::LanguageConfig::default(), provider, None);
            registry.language_for_name("").unwrap()
        };
        let buffer = text::Buffer::new(BufferId::new(1).unwrap(), "a\n  run\nrun");
        let snapshot = buffer.snapshot();
        let found = scan_runnables(&language(Some(Arc::new(RunWords))), snapshot);
        let places = found.iter().map(|(row, _, column, _)| (*row, *column)).collect::<Vec<_>>();
        assert_eq!(places, [(1, 2), (2, 0)]);
        assert_eq!(text::ToOffset::to_offset(&found[0].1, snapshot), 4);
        let RunnableSource::Syntax { tags, symbol, .. } = &found[0].3 else {
            panic!("a scanned runnable builds its tasks later");
        };
        assert_eq!(tags[0].0.as_ref(), "word");
        assert_eq!(symbol.as_deref(), Some("s"));
        assert!(scan_runnables(&language(None), snapshot).is_empty());
    }

    fn tasks(column: u32) -> RunnableTasks {
        RunnableTasks { source: RunnableSource::Lsp(Vec::new()), offset: Anchor::Min, column }
    }

    fn version(value: u32) -> Global {
        let mut version = Global::default();
        version.observe(clock::Lamport { value });
        version
    }

    fn columns<'a>(found: impl Iterator<Item = &'a RunnableTasks>) -> Vec<u32> {
        found.map(|tasks| tasks.column).collect()
    }

    #[test]
    fn insert_keeps_one_version_per_buffer() {
        let buffer = BufferId::new(1).unwrap();
        let mut data = RunnableData::new();
        assert!(data.is_empty());

        data.insert(buffer, &version(1), 3, tasks(3));
        data.insert(buffer, &version(1), 5, tasks(5));
        assert!(!data.is_empty());
        assert_eq!(data.runnables[&buffer].1.len(), 2);

        data.insert(buffer, &version(2), 7, tasks(7));
        assert_eq!(data.runnables[&buffer].0, version(2));
        assert_eq!(data.runnables[&buffer].1.keys().copied().collect::<Vec<_>>(), [7]);

        data.insert(buffer, &version(1), 3, tasks(3));
        assert_eq!(data.runnables[&buffer].1.keys().copied().collect::<Vec<_>>(), [7]);
    }

    #[test]
    fn runnables_in_rows_scans_a_changed_buffer_once() {
        let buffer = BufferId::new(1).unwrap();
        let other = BufferId::new(2).unwrap();
        let mut data = RunnableData::new();
        for row in [1, 4, 9] {
            data.insert(buffer, &version(1), row, tasks(row));
        }

        let mut scanned = FxHashSet::default();
        assert_eq!(columns(data.runnables_in_rows(buffer, &version(1), 2..=9, &mut scanned)), [4, 9]);
        assert!(scanned.is_empty());

        assert_eq!(columns(data.runnables_in_rows(buffer, &version(2), 2..=3, &mut scanned)), [1, 4, 9]);
        assert!(columns(data.runnables_in_rows(buffer, &version(2), 2..=3, &mut scanned)).is_empty());

        assert!(columns(data.runnables_in_rows(other, &version(1), 0..=9, &mut scanned)).is_empty());
    }

    #[test]
    fn covers_needs_same_version() {
        let mut data = RunnableData::new();
        let mut version = Global::default();
        assert!(!data.covers(&version));

        data.queried_version = Some(version.clone());
        assert!(data.covers(&version));

        version.observe(clock::Lamport { value: 1 });
        assert!(!data.covers(&version));
    }
}
