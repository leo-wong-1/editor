use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;

use futures::FutureExt as _;
use futures::future::Shared;
use gpui::App;
use gpui::Context;
use gpui::Entity;
use gpui::Task;
use language::Buffer;
use language::BufferSnapshot;
use multi_buffer::BufferOffset;
use multi_buffer::ExcerptRange;
use text::BufferId;

use super::Editor;
use super::LspDataKind;

impl Editor {
    pub(crate) const fn lsp_data_enabled(&self) -> bool {
        self.enable_lsp_data && self.mode().is_full()
    }

    pub(super) fn lsp_data_buffers(&self, for_buffer: Option<BufferId>, cx: &mut Context<Self>) -> Vec<Entity<Buffer>> {
        let mut seen = HashSet::new();
        self.visible_buffers(cx)
            .into_iter()
            .filter(|buffer| self.is_lsp_relevant(buffer.read(cx).file(), cx))
            .chain(for_buffer.and_then(|buffer_id| self.buffer.read(cx).buffer(buffer_id)))
            .filter(|buffer| {
                let buffer_id = buffer.read(cx).buffer_id();
                for_buffer.is_none_or(|for_buffer| for_buffer == buffer_id)
                    && self.registered_buffers.contains_key(&buffer_id)
            })
            .filter(|buffer| seen.insert(buffer.read(cx).buffer_id()))
            .collect()
    }

    fn is_buffer_visible(&self, buffer_id: BufferId, cx: &mut Context<Self>) -> bool {
        self.buffer.read(cx).is_singleton()
            || self.visible_buffers(cx).iter().any(|buffer| buffer.read(cx).buffer_id() == buffer_id)
    }

    /// Spawns one task per buffer. A full refresh (`for_buffer == None`) replaces every task of `kind`;
    /// a single-buffer refresh replaces only that buffer's task, keeping the others running.
    pub(super) fn spawn_lsp_data_tasks(
        &mut self,
        kind: LspDataKind,
        for_buffer: Option<BufferId>,
        buffers: Vec<Entity<Buffer>>,
        cx: &mut Context<Self>,
        spawn: impl Fn(Entity<Buffer>, &mut Context<Self>) -> Task<()>,
    ) {
        let Some(buffer_id) = for_buffer else {
            self.clear_lsp_data_tasks(kind);
            for buffer in buffers {
                let buffer_id = buffer.read(cx).buffer_id();
                let task = spawn(buffer, cx).shared();
                self.insert_lsp_data_task(kind, buffer_id, task);
            }
            return;
        };

        if let Some(tasks) = self.lsp_data_tasks.get_mut(&buffer_id) {
            tasks.remove(&kind);
        }
        if self.offscreen_lsp_data_tasks.get(&kind).is_some_and(|(task_buffer_id, _)| *task_buffer_id == buffer_id) {
            self.offscreen_lsp_data_tasks.remove(&kind);
        }
        let is_visible = self.is_buffer_visible(buffer_id, cx);
        for buffer in buffers {
            let task = spawn(buffer, cx);
            if is_visible {
                self.insert_lsp_data_task(kind, buffer_id, task.shared());
            } else {
                self.offscreen_lsp_data_tasks.insert(kind, (buffer_id, task));
            }
        }
    }

    fn insert_lsp_data_task(&mut self, kind: LspDataKind, buffer_id: BufferId, task: Shared<Task<()>>) {
        self.lsp_data_tasks.entry(buffer_id).or_default().insert(kind, task);
    }

    fn clear_lsp_data_tasks(&mut self, kind: LspDataKind) {
        for tasks in self.lsp_data_tasks.values_mut() {
            tasks.remove(&kind);
        }
        self.offscreen_lsp_data_tasks.remove(&kind);
    }

    pub(super) fn register_visible_buffers(&mut self, cx: &mut Context<Self>) {
        if !self.lsp_data_enabled() {
            return;
        }
        let visible_buffers: Vec<_> = self
            .visible_buffers(cx)
            .into_iter()
            .filter(|buffer| self.is_lsp_relevant(buffer.read(cx).file(), cx))
            .collect();
        for visible_buffer in visible_buffers {
            self.register_buffer(visible_buffer.read(cx).buffer_id(), cx);
        }
    }

    pub(super) fn register_buffer(&mut self, buffer_id: BufferId, cx: &mut Context<Self>) {
        if !self.lsp_data_enabled() {
            return;
        }

        if !self.registered_buffers.contains_key(&buffer_id)
            && let Some(project) = self.project.as_ref()
        {
            if let Some(buffer) = self.buffer.read(cx).buffer(buffer_id) {
                project.update(cx, |project, cx| {
                    self.registered_buffers
                        .insert(buffer_id, project.register_buffer_with_language_servers(&buffer, cx));
                });
            } else {
                self.registered_buffers.remove(&buffer_id);
            }
        }
    }

    pub(super) const fn disable_lsp_data(&mut self) {
        self.enable_lsp_data = false;
    }

    pub(super) const fn disable_runnables(&mut self) {
        self.enable_runnables = false;
    }

    pub(super) fn is_lsp_relevant(&self, file: Option<&Arc<dyn language::File>>, cx: &App) -> bool {
        let Some(project) = self.project() else {
            return false;
        };
        let Some(buffer_file) = worktree::File::from_dyn(file) else {
            return false;
        };
        let Some(entry_id) = buffer_file.project_entry_id() else {
            return false;
        };
        let project = project.read(cx);
        let Some(buffer_worktree) = project.worktree_for_id(buffer_file.worktree_id(cx), cx) else {
            return false;
        };
        let Some(worktree_entry) = buffer_worktree.read(cx).entry_for_id(entry_id) else {
            return false;
        };
        !worktree_entry.is_ignored
    }

    pub(super) fn visible_buffers(&self, cx: &mut Context<Editor>) -> Vec<Entity<Buffer>> {
        let display_snapshot = self.display_snapshot(cx);
        let visible_range = self.multi_buffer_visible_range(&display_snapshot, cx);
        let multi_buffer = self.buffer().read(cx);
        display_snapshot
            .buffer_snapshot()
            .range_to_buffer_ranges(visible_range)
            .into_iter()
            .filter(|(_, excerpt_visible_range, _)| !excerpt_visible_range.is_empty())
            .filter_map(|(buffer_snapshot, _, _)| multi_buffer.buffer(buffer_snapshot.buffer_id()))
            .collect()
    }

    pub(super) fn visible_buffer_ranges(
        &self,
        cx: &mut Context<Editor>,
    ) -> Vec<(BufferSnapshot, Range<BufferOffset>, ExcerptRange<text::Anchor>)> {
        let display_snapshot = self.display_snapshot(cx);
        let visible_range = self.multi_buffer_visible_range(&display_snapshot, cx);
        display_snapshot
            .buffer_snapshot()
            .range_to_buffer_ranges(visible_range)
            .into_iter()
            .filter(|(_, excerpt_visible_range, _)| !excerpt_visible_range.is_empty())
            .map(|(buffer_snapshot, buffer_offset_range, excerpt_range)| {
                (buffer_snapshot.clone(), buffer_offset_range, excerpt_range)
            })
            .collect()
    }
}
