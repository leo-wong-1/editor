use actions::git_panel::FirstEntry;
use actions::git_panel::LastEntry;
use actions::git_panel::NextEntry;
use actions::git_panel::PreviousEntry;
use actions::git_panel::ToggleFocus;
use git::RepoPath;
use gpui::Context;
use gpui::Entity;
use gpui::ScrollStrategy;
use gpui::Window;
use project::ProjectPath;
use project::git_store::Repository;
use rustc_hash::FxHashSet;

use super::CollapseSelectedEntry;
use super::ExpandSelectedEntry;
use super::GitListEntry;
use super::GitPanel;
use super::GitPanelViewMode;
use super::SelectionTargetKind;
use crate::file_list::GitStatusEntry;
// lint: expect(module_cycle)
use crate::project_diff::ProjectDiff;

/// The identity a row contributes to the multi-selection: files select by
/// repo path, directories select as a unit covering their descendants.
enum RowMark {
    File(RepoPath),
    Directory(RepoPath),
}

/// Marks are recomputed as the base set plus the anchor..cursor range on every
/// extension, so reversing direction shrinks the range instead of growing it.
pub(super) struct MarkRangeGesture {
    anchor_ix: usize,
    base_files: FxHashSet<RepoPath>,
    base_directories: FxHashSet<RepoPath>,
}

/// Tracks, while walking `entries` in display order, whether the current row
/// sits inside a directory that is part of the multi-selection.
#[derive(Default)]
struct MarkedDirectoryCoverage {
    covering_depth: Option<usize>,
}

impl MarkedDirectoryCoverage {
    /// Feeds the next row in display order; returns whether that row is
    /// inside a marked directory.
    fn observe(&mut self, entry: &GitListEntry, marked_directories: &FxHashSet<RepoPath>) -> bool {
        let depth = match entry {
            GitListEntry::Directory(directory) => {
                if self.covers(directory.depth) {
                    return true;
                }
                self.covering_depth = marked_directories.contains(&directory.path).then_some(directory.depth);
                return false;
            }
            // Flat view has no directory rows.
            GitListEntry::Status(_) => return false,
            GitListEntry::TreeStatus(status) => status.depth,
        };
        if self.covers(depth) {
            true
        } else {
            self.covering_depth = None;
            false
        }
    }

    fn covers(&self, depth: usize) -> bool {
        self.covering_depth.is_some_and(|covering_depth| depth > covering_depth)
    }
}

impl GitPanel {
    pub(crate) fn selected_file_history_target(&self) -> Option<(Entity<Repository>, RepoPath)> {
        let entry = self.get_selected_entry()?.status_entry()?;
        let repository = self.active_repository.clone()?;
        if entry.status.is_created() {
            return None;
        }
        Some((repository, entry.repo_path.clone()))
    }

    pub(crate) fn entry_by_path(&self, path: &RepoPath) -> Option<usize> {
        self.entry_index_by_path.get(path).copied()
    }

    fn has_marks(&self) -> bool {
        !self.marked_entries.is_empty() || !self.marked_directories.is_empty()
    }

    pub(super) fn clear_marks(&mut self) {
        self.marked_entries.clear();
        self.marked_directories.clear();
        self.mark_range_gesture = None;
    }

    pub(super) fn clear_marks_and_select(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.clear_marks();
        self.selected_entry = Some(ix);
        cx.notify();
    }

    fn row_mark(&self, ix: usize) -> Option<RowMark> {
        match self.entries.get(ix)? {
            GitListEntry::Status(entry) => Some(RowMark::File(entry.repo_path.clone())),
            GitListEntry::TreeStatus(entry) => Some(RowMark::File(entry.entry.repo_path.clone())),
            GitListEntry::Directory(directory) => Some(RowMark::Directory(directory.path.clone())),
        }
    }

    fn mark_row(&mut self, ix: usize) {
        match self.row_mark(ix) {
            Some(RowMark::File(path)) => {
                self.marked_entries.insert(path);
            }
            Some(RowMark::Directory(key)) => {
                self.marked_directories.insert(key);
            }
            None => {}
        }
    }

    pub(super) fn toggle_mark(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.mark_range_gesture = None;
        if let Some(mark) = self.row_mark(ix) {
            if !self.has_marks()
                && let Some(previous) = self.selected_entry.filter(|&previous| previous != ix)
            {
                self.mark_row(previous);
            }
            match mark {
                RowMark::File(path) => {
                    if !self.marked_entries.remove(&path) {
                        self.marked_entries.insert(path);
                    }
                }
                RowMark::Directory(key) => {
                    if !self.marked_directories.remove(&key) {
                        self.marked_directories.insert(key);
                    }
                }
            }
        }
        self.selected_entry = Some(ix);
        cx.notify();
    }

    fn mark_range(&mut self, anchor_ix: usize, target_ix: usize) {
        let entry_indices: Vec<usize> = match &self.view_mode {
            GitPanelViewMode::Flat => {
                let (start, end) = if anchor_ix <= target_ix { (anchor_ix, target_ix) } else { (target_ix, anchor_ix) };
                (start..=end).collect()
            }
            GitPanelViewMode::Tree(state) => {
                let anchor_pos = state.logical_indices.iter().position(|&ix| ix == anchor_ix);
                let target_pos = state.logical_indices.iter().position(|&ix| ix == target_ix);
                match anchor_pos.zip(target_pos) {
                    Some((anchor_pos, target_pos)) => {
                        let (start, end) =
                            if anchor_pos <= target_pos { (anchor_pos, target_pos) } else { (target_pos, anchor_pos) };
                        state.logical_indices[start..=end].to_vec()
                    }
                    None => vec![target_ix],
                }
            }
        };
        for ix in entry_indices {
            self.mark_row(ix);
        }
    }

    /// Every file in the multi-selection, in display order: files marked
    /// directly plus the descendants of marked directories.
    fn marked_file_entries(&self) -> Vec<GitStatusEntry> {
        let mut coverage = MarkedDirectoryCoverage::default();
        let mut marked = Vec::new();
        let mut seen_paths = FxHashSet::default();
        for entry in &self.entries {
            let covered = coverage.observe(entry, &self.marked_directories);
            if let Some(status_entry) = entry.status_entry()
                && (covered || self.marked_entries.contains(&status_entry.repo_path))
                && seen_paths.insert(status_entry.repo_path.clone())
            {
                marked.push(status_entry.clone());
            }
        }
        marked
    }

    pub(super) fn selection_target_kind(&self) -> Option<SelectionTargetKind> {
        if self.use_selected_entry() {
            return match self.selected_entry.and_then(|ix| self.entries.get(ix)) {
                Some(GitListEntry::Status(_) | GitListEntry::TreeStatus(_)) => Some(SelectionTargetKind::File),
                Some(GitListEntry::Directory(_)) => Some(SelectionTargetKind::Directory),
                _ => None,
            };
        }

        match (self.marked_entries.len(), self.marked_directories.len()) {
            (0, 0) => None,
            (0, 1) => Some(SelectionTargetKind::Directory),
            (1, 0) => Some(SelectionTargetKind::File),
            _ => Some(SelectionTargetKind::Multiple),
        }
    }

    /// Determines whether file operations should use the currently selected
    /// entry or the marked entries.
    fn use_selected_entry(&self) -> bool {
        let marked_count = self.marked_entries.len() + self.marked_directories.len();
        let selected_is_marked = self.selected_entry.is_some_and(|index| self.row_is_marked(index));

        match marked_count {
            0 => true,
            1 => !selected_is_marked,
            _ => false,
        }
    }

    /// Checks whether the entry at `index` is explicitly marked.
    pub(super) fn row_is_marked(&self, index: usize) -> bool {
        self.entries.get(index).is_some_and(|entry| match entry {
            GitListEntry::Status(entry) => self.marked_entries.contains(&entry.repo_path),
            GitListEntry::TreeStatus(entry) => self.marked_entries.contains(&entry.entry.repo_path),
            GitListEntry::Directory(entry) => self.marked_directories.contains(&entry.path),
        })
    }

    /// A single mark on another row does not override the selection, matching
    /// the project panel.
    pub(super) fn effective_status_entries(&self) -> Vec<GitStatusEntry> {
        let entry = self.selected_entry.and_then(|ix| self.entries.get(ix));

        if self.use_selected_entry() {
            if let Some(status_entry) = entry.and_then(|entry| entry.status_entry()) {
                return vec![status_entry.clone()];
            }

            // If using the selected entry and it is a directory, we'll want to
            // return the directory's descendants instead.
            if entry.and_then(GitListEntry::directory_entry).is_some() {
                return self
                    .selected_entry
                    .and_then(|ix| self.directory_descendants(ix))
                    .map_or_default(<[GitStatusEntry]>::to_vec);
            }
        }

        self.marked_file_entries()
    }

    pub(super) fn effective_repo_paths(&self) -> Vec<RepoPath> {
        let selected_index = self.selected_entry;
        let selected_path = self.get_selected_entry().map(GitListEntry::repo_path);
        if let Some(path) = selected_path {
            let selected_is_marked =
                selected_index.and_then(|index| self.row_mark(index)).is_some_and(|mark| match mark {
                    RowMark::File(path) => self.marked_entries.contains(&path),
                    RowMark::Directory(key) => self.marked_directories.contains(&key),
                });
            let mark_count = self.marked_entries.len() + self.marked_directories.len();
            if mark_count == 0 || mark_count == 1 && !selected_is_marked {
                return vec![path.clone()];
            }
        }

        let mut paths = Vec::new();
        let mut seen_paths = FxHashSet::default();
        for (index, entry) in self.entries.iter().enumerate() {
            let marked = match self.row_mark(index) {
                Some(RowMark::File(path)) => self.marked_entries.contains(&path),
                Some(RowMark::Directory(key)) => self.marked_directories.contains(&key),
                None => false,
            };
            let path = entry.repo_path();
            if marked && seen_paths.insert(path.clone()) {
                paths.push(path.clone());
            }
        }
        paths
    }

    pub(super) fn cancel(&mut self, _: &actions::menu::Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_marks() {
            self.clear_marks();
            cx.notify();
        } else {
            window.dispatch_action(Box::new(ToggleFocus), cx);
        }
    }

    /// `origin_ix` anchors a new gesture when none is active.
    pub(super) fn apply_range_gesture(&mut self, origin_ix: usize, target_ix: usize) {
        if self.mark_range_gesture.is_none() {
            self.mark_range_gesture = Some(MarkRangeGesture {
                anchor_ix: origin_ix,
                base_files: self.marked_entries.clone(),
                base_directories: self.marked_directories.clone(),
            });
        }
        let Some(gesture) = &self.mark_range_gesture else {
            return;
        };
        let anchor_ix = gesture.anchor_ix;
        self.marked_entries = gesture.base_files.clone();
        self.marked_directories = gesture.base_directories.clone();
        self.mark_range(anchor_ix, target_ix);
    }

    pub(crate) fn select_entry_by_path(&mut self, path: &ProjectPath, window: &mut Window, cx: &mut Context<Self>) {
        let Some(git_repo) = self.active_repository.as_ref() else {
            return;
        };

        let Some(repo_path) = git_repo.read(cx).project_path_to_repo_path(path, cx) else {
            return;
        };

        let mut needs_rebuild = false;
        if let Some(tree_state) = self.view_mode.tree_state_mut() {
            let mut current_dir = repo_path.parent();
            while let Some(dir) = current_dir {
                let key = RepoPath::from_rel_path(dir);

                if tree_state.expanded_dirs.get(&key) == Some(&false) {
                    tree_state.expanded_dirs.insert(key, true);
                    needs_rebuild = true;
                }

                current_dir = dir.parent();
            }
        }

        if needs_rebuild {
            self.update_visible_entries(window, cx);
        }

        let Some(ix) = self.entry_by_path(&repo_path) else {
            return;
        };

        self.selected_entry = Some(ix);
        self.scroll_to_selected_entry(cx);
    }

    fn scroll_to_selected_entry(&self, cx: &mut Context<Self>) {
        let Some(selected_entry) = self.selected_entry else {
            cx.notify();
            return;
        };

        let visible_index = match &self.view_mode {
            GitPanelViewMode::Flat => Some(selected_entry),
            GitPanelViewMode::Tree(state) => state.logical_indices.iter().position(|&ix| ix == selected_entry),
        };

        if let Some(visible_index) = visible_index {
            self.scroll_handle.scroll_to_item(visible_index, ScrollStrategy::Center);
        }

        cx.notify();
    }

    pub(super) fn expand_selected_entry(
        &mut self,
        _: &ExpandSelectedEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.get_selected_entry().cloned() else {
            return;
        };

        if let GitListEntry::Directory(dir_entry) = entry {
            if dir_entry.expanded {
                self.select_next(&actions::menu::SelectNext, window, cx);
            } else {
                self.toggle_directory(&dir_entry.path, window, cx);
            }
        } else {
            self.select_next(&actions::menu::SelectNext, window, cx);
        }
    }

    /// Finds the nearest expanded directory at or above the given path.
    fn nearest_expanded_directory_key(&self, path: &RepoPath) -> Option<RepoPath> {
        let tree_state = self.view_mode.tree_state()?;
        let mut candidate_path = Some(path.clone());

        while let Some(path) = candidate_path {
            candidate_path = path.parent().map(RepoPath::from_rel_path);
            if tree_state.expanded_dirs.get(&path).copied() == Some(true) {
                return Some(path);
            }
        }

        None
    }

    fn directory_entry_index(&self, key: &RepoPath) -> Option<usize> {
        self.entries.iter().position(|entry| entry.directory_entry().is_some_and(|directory| directory.path == *key))
    }

    /// Walks up from a file or collapsed directory to the nearest expanded one;
    /// other entry types select the previous entry.
    pub(super) fn collapse_selected_entry(
        &mut self,
        _: &CollapseSelectedEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(selected_index) = self.selected_entry else {
            return;
        };

        let directory_key = match self.entries.get(selected_index) {
            Some(GitListEntry::Directory(directory)) => self.nearest_expanded_directory_key(&directory.path),
            Some(GitListEntry::TreeStatus(status)) => self.nearest_expanded_directory_key(&status.entry.repo_path),
            _ => None,
        };

        let Some(directory_key) = directory_key else {
            self.select_previous(&actions::menu::SelectPrevious, window, cx);
            return;
        };

        self.toggle_directory(&directory_key, window, cx);

        if let Some(index) = self.directory_entry_index(&directory_key) {
            self.selected_entry = Some(index);
            self.scroll_to_selected_entry(cx);
        }
    }

    pub(super) fn select_first(
        &mut self,
        _: &actions::menu::SelectFirst,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let first_entry = match &self.view_mode {
            GitPanelViewMode::Flat => (!self.entries.is_empty()).then_some(0),
            GitPanelViewMode::Tree(state) => state.logical_indices.first().copied(),
        };

        if let Some(first_entry) = first_entry {
            self.mark_range_gesture = None;
            self.selected_entry = Some(first_entry);
            self.scroll_to_selected_entry(cx);
        }
    }

    pub(super) fn select_previous(
        &mut self,
        _: &actions::menu::SelectPrevious,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let item_count = self.entries.len();
        if item_count == 0 {
            return;
        }

        let Some(selected_entry) = self.selected_entry else {
            return;
        };

        let new_index = match &self.view_mode {
            GitPanelViewMode::Flat => selected_entry.saturating_sub(1),
            GitPanelViewMode::Tree(state) => {
                let Some(current_logical_index) = state.logical_indices.iter().position(|&i| i == selected_entry)
                else {
                    return;
                };

                state.logical_indices[current_logical_index.saturating_sub(1)]
            }
        };

        if selected_entry == 0 && new_index == 0 {
            return;
        }

        self.move_selection(selected_entry, new_index, window, cx);
    }

    pub(super) fn select_next(&mut self, _: &actions::menu::SelectNext, window: &mut Window, cx: &mut Context<Self>) {
        let item_count = self.entries.len();
        if item_count == 0 {
            return;
        }

        let Some(selected_entry) = self.selected_entry else {
            return;
        };

        let new_index = match &self.view_mode {
            GitPanelViewMode::Flat => {
                if selected_entry >= item_count.saturating_sub(1) {
                    return;
                }

                selected_entry.saturating_add(1)
            }
            GitPanelViewMode::Tree(state) => {
                let Some(current_logical_index) = state.logical_indices.iter().position(|&i| i == selected_entry)
                else {
                    return;
                };

                let Some(new_index) = state.logical_indices.get(current_logical_index.saturating_add(1)).copied()
                else {
                    return;
                };

                new_index
            }
        };

        self.move_selection(selected_entry, new_index, window, cx);
    }

    fn move_selection(&mut self, from: usize, to: usize, window: &Window, cx: &mut Context<Self>) {
        if to >= self.entries.len() {
            return;
        }
        if window.modifiers().shift {
            self.apply_range_gesture(from, to);
        } else {
            self.mark_range_gesture = None;
        }
        self.selected_entry = Some(to);
        self.scroll_to_selected_entry(cx);
    }

    pub(super) fn select_last(&mut self, _: &actions::menu::SelectLast, _window: &mut Window, cx: &mut Context<Self>) {
        let last_entry = match &self.view_mode {
            GitPanelViewMode::Flat => self.entries.len().checked_sub(1),
            GitPanelViewMode::Tree(state) => state.logical_indices.last().copied(),
        };

        if let Some(last_entry) = last_entry {
            self.mark_range_gesture = None;
            self.selected_entry = Some(last_entry);
            self.scroll_to_selected_entry(cx);
        }
    }

    /// Show diff view at selected entry, only if the diff view is open.
    fn move_diff_to_entry(&self, window: &mut Window, cx: &mut Context<Self>) {
        (|| {
            let workspace = self.workspace.upgrade()?;
            let selected_index = self.selected_entry?;
            let entry = self.entries.get(selected_index)?.status_entry()?;

            // lint: expect(module_cycle)
            if let Some(project_diff) = workspace.read(cx).item_of_type::<ProjectDiff>(cx) {
                project_diff.update(cx, |project_diff, cx| {
                    // lint: expect(module_cycle)
                    project_diff.move_to_entry(entry, window, cx);
                });
            }

            Some(())
        })();
    }

    pub(super) fn first_entry(&mut self, _: &FirstEntry, window: &mut Window, cx: &mut Context<Self>) {
        self.select_first(&actions::menu::SelectFirst, window, cx);
        self.move_diff_to_entry(window, cx);
    }

    pub(super) fn last_entry(&mut self, _: &LastEntry, window: &mut Window, cx: &mut Context<Self>) {
        self.select_last(&actions::menu::SelectLast, window, cx);
        self.move_diff_to_entry(window, cx);
    }

    pub(super) fn next_entry(&mut self, _: &NextEntry, window: &mut Window, cx: &mut Context<Self>) {
        self.select_next(&actions::menu::SelectNext, window, cx);
        self.move_diff_to_entry(window, cx);
    }

    pub(super) fn previous_entry(&mut self, _: &PreviousEntry, window: &mut Window, cx: &mut Context<Self>) {
        self.select_previous(&actions::menu::SelectPrevious, window, cx);
        self.move_diff_to_entry(window, cx);
    }

    pub(super) fn select_first_entry_if_none(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let have_entries = self
            .active_repository
            .as_ref()
            .is_some_and(|active_repository| active_repository.read(cx).status_summary().count > 0);
        if have_entries && self.selected_entry.is_none() {
            self.select_first(&actions::menu::SelectFirst, window, cx);
        }
    }

    pub(super) fn select_last_entry_if_out_of_bounds(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(idx) = self.selected_entry
            && idx >= self.entries.len()
        {
            self.select_last(&actions::menu::SelectLast, window, cx);
        }
    }

    fn get_selected_entry(&self) -> Option<&GitListEntry> {
        let i = self.selected_entry?;
        self.entries.get(i)
    }

    pub(super) fn change_entries_by_path(&self) -> impl Iterator<Item = &GitStatusEntry> {
        // A grouping can project one changed file into multiple list rows.
        let mut seen = FxHashSet::default();
        self.entries.iter().filter_map(GitListEntry::status_entry).filter(move |entry| seen.insert(&entry.repo_path))
    }

    pub(super) fn directory_descendants(&self, entry_index: usize) -> Option<&[GitStatusEntry]> {
        let GitListEntry::Directory(directory) = self.entries.get(entry_index)? else {
            return None;
        };

        self.view_mode.tree_state()?.directory_descendants.get(&directory.path).map(Vec::as_slice)
    }

    /// Returns the list of entries that are children of the directory where the
    /// context menu is deployed, if deployed.
    pub(super) fn directory_context_descendants(&self) -> Option<&[GitStatusEntry]> {
        let entry_index = self.context_menu.as_ref()?.target_entry_index?;
        self.directory_descendants(entry_index)
    }
}
