use std::ops::Range;
use std::sync::Arc;

use buffer_diff::BufferDiff;
use buffer_diff::DiffHunk;
use buffer_diff::DiffHunkSecondaryStatus;
use buffer_diff::PendingHunk;
use buffer_diff::PendingSense;
use exception::Exception;
use exception::exception;
use futures::FutureExt;
use futures::future;
use gpui::App;
use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::Context;
use gpui::Entity;
use gpui::Task;
use gpui::WeakEntity;
use language::Buffer;
use text::Anchor;
use text::BufferId;
use text::OffsetRangeExt as _;
use text::ToOffset as _;

use super::DiffKind;
use super::GitStore;
use super::GitStoreEvent;
use super::Repository;
use super::buffer_git_state::BufferGitState;
use super::buffer_git_state::DiffBasesChange;
use super::buffer_git_state::GitDiffOperations;
use super::conflict_set::ConflictSet;

fn pending_hunks(hunks: &[DiffHunk], version: &clock::Global, sense: PendingSense) -> Vec<PendingHunk> {
    hunks
        .iter()
        .map(|hunk| {
            PendingHunk::new(hunk.buffer_range.clone(), hunk.diff_base_byte_range.clone(), version.clone(), sense)
        })
        .collect()
}

impl GitStore {
    fn open_unstaged_diff(
        &mut self,
        buffer: Entity<Buffer>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Entity<BufferDiff>, Exception>> {
        let buffer_id = buffer.read(cx).buffer_id();
        if let Some(diff_state) = self.diffs.get(&buffer_id)
            && let Some(unstaged_diff) = diff_state.read(cx).unstaged_diff.as_ref().and_then(WeakEntity::upgrade)
        {
            if let Some(task) = diff_state.update(cx, |diff_state, _| diff_state.wait_for_recalculation()) {
                return cx.background_executor().spawn(async move {
                    task.await;
                    Ok(unstaged_diff)
                });
            }
            return Task::ready(Ok(unstaged_diff));
        }

        let Some((repo, repo_path)) = self.repository_and_path_for_buffer_id(buffer.read(cx).buffer_id(), cx) else {
            return Task::ready(Err(exception!("failed to find git repository for buffer")));
        };

        let is_symlink = Self::buffer_is_symlink(&buffer, cx);
        let task = self
            .loading_diffs
            .entry((buffer_id, DiffKind::Unstaged))
            .or_insert_with(|| {
                let staged_text = if is_symlink {
                    Task::ready(Ok(None))
                } else {
                    repo.update(cx, |repo, cx| repo.load_staged_text(repo_path, cx))
                };
                cx.spawn(async move |this, cx| {
                    Self::open_diff_internal(
                        this,
                        DiffKind::Unstaged,
                        staged_text.await.map(DiffBasesChange::Index),
                        buffer,
                        cx,
                    )
                    .await
                    .map_err(Arc::new)
                })
                .shared()
            })
            .clone();

        cx.background_spawn(async move { task.await.map_err(Arc::unwrap_or_clone) })
    }

    /// "Stage" is the same index change from either view, so uncommitted-diff callers pass its unstaged
    /// secondary; decomposing into unstaged hunks avoids any worktree->index projection.
    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    pub(crate) fn stage_hunks(
        &self,
        buffer: Entity<Buffer>,
        unstaged_diff: Entity<BufferDiff>,
        worktree_ranges: &[Range<Anchor>],
        cx: &mut Context<Self>,
    ) -> Result<(), Exception> {
        if worktree_ranges.is_empty() {
            return Ok(());
        }
        let buffer_snapshot = buffer.read(cx).snapshot();
        let buffer_id = buffer_snapshot.buffer_id();
        let file_exists = buffer_snapshot.file().is_some_and(|file| file.disk_state().exists());

        let unstaged_snapshot = unstaged_diff.read(cx).snapshot(cx);

        // Raw hunks (ignoring optimistic suppression) so re-staging an optimistically unstaged hunk still
        // finds it; footprints drop covered earlier edits even where the raw diff is empty.
        let mut unstaged_hunks = Vec::new();
        let mut index_footprints = Vec::new();
        for range in worktree_ranges {
            unstaged_hunks.extend(unstaged_snapshot.raw_hunks_intersecting_range(range.clone(), &buffer_snapshot));
            index_footprints.push(unstaged_snapshot.base_text_range_for_buffer_range(range.clone(), &buffer_snapshot));
        }
        unstaged_hunks.sort_by_key(|hunk| hunk.buffer_range.start.to_offset(&buffer_snapshot));
        unstaged_hunks.dedup_by(|a, b| a.buffer_range.start == b.buffer_range.start);

        // The uncommitted hunks the region covers get the optimistic
        // "staging" secondary status (free cross-view update).
        let uncommitted_diff = self.get_uncommitted_diff(buffer_id, cx);
        let mut uncommitted_hunks = Vec::new();
        if let Some(uncommitted_diff) = &uncommitted_diff {
            let uncommitted_snapshot = uncommitted_diff.read(cx).snapshot(cx);
            for range in worktree_ranges {
                uncommitted_hunks.extend(
                    uncommitted_snapshot
                        .hunks_intersecting_range(range.clone(), &buffer_snapshot)
                        .filter(|hunk| hunk.secondary_status != DiffHunkSecondaryStatus::NoSecondaryHunk),
                );
            }
            uncommitted_hunks.sort_by_key(|hunk| hunk.buffer_range.start.to_offset(&buffer_snapshot));
            uncommitted_hunks.dedup_by(|a, b| a.buffer_range.start == b.buffer_range.start);
        }

        let index_edits = file_exists.then(|| {
            unstaged_hunks
                .iter()
                .map(|hunk| {
                    let worktree_range = hunk.buffer_range.to_offset(&buffer_snapshot);
                    let replacement: Arc<str> =
                        Arc::from(buffer_snapshot.text_for_range(worktree_range).collect::<String>());
                    (hunk.diff_base_byte_range.clone(), replacement)
                })
                .collect::<Vec<_>>()
        });

        let version = buffer_snapshot.version().clone();
        let unstaged_pending = pending_hunks(&unstaged_hunks, &version, PendingSense::Suppress);
        let uncommitted_pending =
            pending_hunks(&uncommitted_hunks, &version, PendingSense::SetSecondaryStatus { stage: true });
        drop(unstaged_snapshot);

        let diff_state =
            self.diffs.get(&buffer_id).cloned().ok_or_else(|| exception!("failed to find git state for buffer"))?;
        diff_state.update(cx, |diff_state, _| {
            diff_state.remove_overlapping_pending_index_edits(&index_footprints);
            diff_state.insert_pending_index_edits(index_edits);
        });

        if let Some(uncommitted_diff) = uncommitted_diff {
            uncommitted_diff.update(cx, |diff, cx| {
                diff.set_pending_hunks(&uncommitted_pending, &buffer_snapshot, cx);
            });
        }
        unstaged_diff.update(cx, |diff, cx| {
            diff.set_pending_hunks(&unstaged_pending, &buffer_snapshot, cx);
        });

        self.write_optimistic_index(buffer_id, cx);
        Ok(())
    }

    /// Acted-on hunks are HEAD-vs-worktree, so this needs the worktree->index projection.
    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    pub(crate) fn unstage_uncommitted_hunks(
        &self,
        buffer: Entity<Buffer>,
        uncommitted_diff: Entity<BufferDiff>,
        worktree_ranges: &[Range<Anchor>],
        cx: &mut Context<Self>,
    ) -> Result<(), Exception> {
        if worktree_ranges.is_empty() {
            return Ok(());
        }
        let buffer_snapshot = buffer.read(cx).snapshot();
        let buffer_id = buffer_snapshot.buffer_id();
        let file_exists = buffer_snapshot.file().is_some_and(|file| file.disk_state().exists());

        let uncommitted_snapshot = uncommitted_diff.read(cx).snapshot(cx);
        let unstaged_snapshot =
            uncommitted_snapshot.secondary_diff().ok_or_else(|| exception!("diff has no unstaged secondary"))?;

        let mut hunks = Vec::new();
        for range in worktree_ranges {
            hunks.extend(uncommitted_snapshot.hunks_intersecting_range(range.clone(), &buffer_snapshot));
        }
        hunks.sort_by_key(|hunk| hunk.buffer_range.start.to_offset(&buffer_snapshot));
        hunks.dedup_by(|a, b| a.buffer_range.start == b.buffer_range.start);

        let (index_edits, pending) = uncommitted_snapshot.compute_uncommitted_index_edits(
            unstaged_snapshot,
            false,
            &hunks,
            &buffer_snapshot,
            file_exists,
        );
        drop(uncommitted_snapshot);

        let diff_state =
            self.diffs.get(&buffer_id).cloned().ok_or_else(|| exception!("failed to find git state for buffer"))?;
        diff_state.update(cx, |diff_state, _| diff_state.insert_pending_index_edits(index_edits));

        uncommitted_diff.update(cx, |diff, cx| {
            diff.set_pending_hunks(&pending, &buffer_snapshot, cx);
        });

        self.write_optimistic_index(buffer_id, cx);
        Ok(())
    }

    /// Derives the desired index text from the buffer's optimistic patch and
    /// schedules the write.
    fn write_optimistic_index(&self, buffer_id: BufferId, cx: &mut Context<Self>) {
        let Some(diff_state) = self.diffs.get(&buffer_id) else {
            return;
        };
        let new_index_text = diff_state.read(cx).pending_index_text(cx).map(|rope| rope.to_string());
        self.write_index_text_for_buffer_id(buffer_id, new_index_text, cx);
    }

    pub(crate) fn open_diff_since(
        &mut self,
        oid: Option<git::Oid>,
        buffer: Entity<Buffer>,
        repo: Entity<Repository>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Entity<BufferDiff>, Exception>> {
        let buffer_id = buffer.read(cx).buffer_id();

        if let Some(diff_state) = self.diffs.get(&buffer_id)
            && let Some(oid_diff) = diff_state.read(cx).oid_diff(oid)
        {
            if let Some(task) = diff_state.update(cx, |diff_state, _| diff_state.wait_for_recalculation()) {
                return cx.background_executor().spawn(async move {
                    task.await;
                    Ok(oid_diff)
                });
            }
            return Task::ready(Ok(oid_diff));
        }

        let diff_kind = DiffKind::SinceOid(oid);
        if let Some(task) = self.loading_diffs.get(&(buffer_id, diff_kind)) {
            let task = task.clone();
            return cx.background_spawn(async move { task.await.map_err(Arc::unwrap_or_clone) });
        }

        let task = cx
            .spawn(async move |this, cx| {
                let result: Result<Entity<BufferDiff>, Exception> = async {
                    let content: Option<Arc<str>> = match oid {
                        None => None,
                        Some(oid) => Some({
                            let mut content = repo.update(cx, |repo, cx| repo.load_blob_content(oid, cx)).await?;
                            text::LineEnding::normalize(&mut content);
                            content.into()
                        }),
                    };
                    let (buffer_snapshot, language_registry) =
                        buffer.read_with(cx, |buffer, _| (buffer.snapshot(), buffer.language_registry()));
                    let buffer_version = buffer_snapshot.version.clone();
                    let buffer_diff = cx.new(|cx| {
                        BufferDiff::new(&buffer_snapshot, buffer_snapshot.language().cloned(), language_registry, cx)
                    });

                    buffer_diff
                        .update(cx, |buffer_diff, cx| {
                            buffer_diff.set_base_text(content.clone(), buffer_snapshot.text, cx)
                        })
                        .await;
                    let unstaged_diff =
                        this.update(cx, |this, cx| this.open_unstaged_diff(buffer.clone(), cx))?.await?;
                    buffer_diff.update(cx, |buffer_diff, _| {
                        buffer_diff.set_secondary_diff(unstaged_diff);
                    });

                    let recalculation = this.update(cx, |this, cx| {
                        let git_store = cx.weak_entity();
                        let diff_state = this
                            .diffs
                            .entry(buffer_id)
                            .or_insert_with(|| cx.new(|cx| BufferGitState::new(git_store, cx)));

                        diff_state.update(cx, |state, cx| {
                            if let Some(oid) = oid
                                && let Some(content) = content
                            {
                                state.oid_texts.insert(oid, content);
                            }
                            state.oid_diffs.insert(oid, buffer_diff.downgrade());
                            let buffer = buffer.read(cx);
                            if buffer.version() != buffer_version {
                                state.recalculate_diffs(buffer.text_snapshot(), cx);
                            }
                            state.wait_for_recalculation()
                        })
                    })?;
                    if let Some(recalculation) = recalculation {
                        recalculation.await;
                    }

                    Ok(buffer_diff)
                }
                .await;
                // Remove the entry on failure too, so the next call retries the load.
                this.update(cx, |this, _| {
                    this.loading_diffs.remove(&(buffer_id, diff_kind));
                })
                .ok();
                result.map_err(Arc::new)
            })
            .shared();

        self.loading_diffs.insert((buffer_id, diff_kind), task.clone());
        cx.background_spawn(async move { task.await.map_err(Arc::unwrap_or_clone) })
    }

    pub fn open_uncommitted_diff(
        &mut self,
        buffer: Entity<Buffer>,
        cx: &mut Context<Self>,
    ) -> Task<Result<Entity<BufferDiff>, Exception>> {
        let buffer_id = buffer.read(cx).buffer_id();

        if let Some(diff_state) = self.diffs.get(&buffer_id)
            && let Some(uncommitted_diff) = diff_state.read(cx).uncommitted_diff.as_ref().and_then(WeakEntity::upgrade)
        {
            if let Some(task) = diff_state.update(cx, |diff_state, _| diff_state.wait_for_recalculation()) {
                return cx.background_executor().spawn(async move {
                    task.await;
                    Ok(uncommitted_diff)
                });
            }
            return Task::ready(Ok(uncommitted_diff));
        }

        let Some((repo, repo_path)) = self.repository_and_path_for_buffer_id(buffer.read(cx).buffer_id(), cx) else {
            return Task::ready(Err(exception!("failed to find git repository for buffer")));
        };

        let is_symlink = Self::buffer_is_symlink(&buffer, cx);
        let task = self
            .loading_diffs
            .entry((buffer_id, DiffKind::Uncommitted))
            .or_insert_with(|| {
                let changes = if is_symlink {
                    Task::ready(Ok(DiffBasesChange::Both(None)))
                } else {
                    repo.update(cx, |repo, cx| repo.load_committed_text(repo_path, cx))
                };

                // todo(lw): hot foreground spawn
                cx.spawn(async move |this, cx| {
                    Self::open_diff_internal(this, DiffKind::Uncommitted, changes.await, buffer, cx)
                        .await
                        .map_err(Arc::new)
                })
                .shared()
            })
            .clone();

        cx.background_spawn(async move { task.await.map_err(Arc::unwrap_or_clone) })
    }

    async fn open_diff_internal(
        this: WeakEntity<Self>,
        kind: DiffKind,
        texts: Result<DiffBasesChange, Exception>,
        buffer_entity: Entity<Buffer>,
        cx: &mut AsyncApp,
    ) -> Result<Entity<BufferDiff>, Exception> {
        let diff_bases_change = match texts {
            Err(e) => {
                this.update(cx, |this, cx| {
                    let buffer = buffer_entity.read(cx);
                    let buffer_id = buffer.buffer_id();
                    this.loading_diffs.remove(&(buffer_id, kind));
                })?;
                return Err(e);
            }
            Ok(change) => change,
        };

        this.update(cx, |this, cx| {
            let buffer = buffer_entity.read(cx);
            let buffer_id = buffer.buffer_id();
            let language = buffer.language().cloned();
            let language_registry = buffer.language_registry();
            let text_snapshot = buffer.text_snapshot();
            this.loading_diffs.remove(&(buffer_id, kind));

            let git_store = cx.weak_entity();
            let project = this.project.clone();
            let diff_state =
                this.diffs.entry(buffer_id).or_insert_with(|| cx.new(|cx| BufferGitState::new(git_store.clone(), cx)));

            let existing_unstaged_diff = diff_state.read(cx).unstaged_diff();

            let diff = if kind == DiffKind::Unstaged
                && let Some(existing_unstaged_diff) = existing_unstaged_diff.clone()
            {
                existing_unstaged_diff
            } else {
                match kind {
                    DiffKind::Unstaged => {
                        let base_text_buffer = diff_state.update(cx, BufferGitState::get_or_create_index_text_buffer);
                        cx.new(|cx| {
                            let mut diff = BufferDiff::new_with_base_text_buffer(&text_snapshot, base_text_buffer, cx);
                            if let Some(project) = project.clone() {
                                diff.set_operations(Arc::new(GitDiffOperations { project, kind }));
                            }
                            diff
                        })
                    }
                    DiffKind::Uncommitted => {
                        let base_text_buffer = diff_state.update(cx, BufferGitState::get_or_create_head_text_buffer);
                        cx.new(|cx| {
                            let mut diff = BufferDiff::new_with_base_text_buffer(&text_snapshot, base_text_buffer, cx);
                            if let Some(project) = project.clone() {
                                diff.set_operations(Arc::new(GitDiffOperations { project, kind }));
                            }
                            diff
                        })
                    }
                    DiffKind::SinceOid(_) => {
                        unreachable!("open_diff_internal is not used for OID diffs")
                    }
                }
            };
            diff_state.update(cx, |diff_state, cx| {
                diff_state.language = language;
                diff_state.language_registry = language_registry;

                match kind {
                    DiffKind::Unstaged => diff_state.unstaged_diff = Some(diff.downgrade()),
                    DiffKind::Uncommitted => {
                        let unstaged_diff = if let Some(diff) = existing_unstaged_diff {
                            diff
                        } else {
                            let base_text_buffer = diff_state.get_or_create_index_text_buffer(cx);
                            let unstaged_diff = cx.new(|cx| {
                                let mut diff =
                                    BufferDiff::new_with_base_text_buffer(&text_snapshot, base_text_buffer, cx);
                                if let Some(project) = project.clone() {
                                    diff.set_operations(Arc::new(GitDiffOperations {
                                        project,
                                        kind: DiffKind::Unstaged,
                                    }));
                                }
                                diff
                            });
                            diff_state.unstaged_diff = Some(unstaged_diff.downgrade());
                            unstaged_diff
                        };

                        diff.update(cx, |diff, _| diff.set_secondary_diff(unstaged_diff));
                        diff_state.uncommitted_diff = Some(diff.downgrade());
                    }
                    DiffKind::SinceOid(_) => {
                        unreachable!("open_diff_internal is not used for OID diffs")
                    }
                }

                diff_state.diff_bases_changed(text_snapshot, Some(diff_bases_change), cx);
                let rx = diff_state.wait_for_recalculation();

                Ok::<_, Exception>(async move {
                    if let Some(rx) = rx {
                        rx.await;
                    }
                    Ok(diff)
                })
            })
        })??
        .await
    }

    fn get_uncommitted_diff(&self, buffer_id: BufferId, cx: &App) -> Option<Entity<BufferDiff>> {
        let diff_state = self.diffs.get(&buffer_id)?;
        diff_state.read(cx).uncommitted_diff.as_ref()?.upgrade()
    }

    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    pub fn open_conflict_set(&mut self, buffer: Entity<Buffer>, cx: &mut Context<Self>) -> Task<Entity<ConflictSet>> {
        let buffer_id = buffer.read(cx).buffer_id();

        if let Some(git_state) = self.diffs.get(&buffer_id)
            && let Some(conflict_set) = git_state.read(cx).conflict_set.as_ref().and_then(WeakEntity::upgrade)
        {
            let conflict_set = conflict_set;
            let buffer_snapshot = buffer.read(cx).text_snapshot();

            let rx = git_state.update(cx, |state, cx| state.reparse_conflict_markers(buffer_snapshot, cx));

            return cx.spawn(async move |_, _| {
                rx.await.ok();
                conflict_set
            });
        }

        let is_unmerged = self
            .repository_and_path_for_buffer_id(buffer_id, cx)
            .is_some_and(|(repo, path)| repo.read(cx).snapshot.has_conflict(&path));
        let git_store = cx.weak_entity();
        let buffer_git_state =
            self.diffs.entry(buffer_id).or_insert_with(|| cx.new(|cx| BufferGitState::new(git_store, cx)));
        let conflict_set = cx.new(|cx| ConflictSet::new(buffer_id, is_unmerged, cx));

        self.subscriptions.push(cx.subscribe(&conflict_set, |_, _, _, cx| {
            cx.emit(GitStoreEvent::ConflictsUpdated);
        }));

        let rx = buffer_git_state.update(cx, |state, cx| {
            state.conflict_set = Some(conflict_set.downgrade());
            let buffer_snapshot = buffer.read(cx).text_snapshot();
            state.reparse_conflict_markers(buffer_snapshot, cx)
        });

        cx.spawn(async move |_, _| {
            rx.await.ok();
            conflict_set
        })
    }

    pub(crate) fn recalculate_buffer_diffs(
        &mut self,
        buffers: Vec<Entity<Buffer>>,
        cx: &mut Context<Self>,
    ) -> impl Future<Output = ()> + use<> {
        let mut futures = Vec::new();
        for buffer in buffers {
            if let Some(diff_state) = self.diffs.get_mut(&buffer.read(cx).buffer_id()) {
                let buffer = buffer.read(cx).text_snapshot();
                diff_state.update(cx, |diff_state, cx| {
                    diff_state.recalculate_diffs(buffer.clone(), cx);
                    futures.extend(diff_state.wait_for_recalculation().map(FutureExt::boxed));
                });
                futures.push(
                    diff_state.update(cx, |diff_state, cx| {
                        diff_state.reparse_conflict_markers(buffer, cx).map(|_| {}).boxed()
                    }),
                );
            }
        }
        async move {
            future::join_all(futures).await;
        }
    }

    fn write_index_text_for_buffer_id(
        &self,
        buffer_id: BufferId,
        new_index_text: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(diff_state) = self.diffs.get(&buffer_id) else {
            return;
        };
        let hunk_staging_operation_count = diff_state.update(cx, |diff_state, _| {
            diff_state.hunk_staging_operation_count += 1;
            diff_state.hunk_staging_operation_count
        });
        let Some((repo, path)) = self.repository_and_path_for_buffer_id(buffer_id, cx) else {
            return;
        };
        let recv = repo.update(cx, |repo, cx| {
            log::debug!("hunks changed for {}", path.as_unix_str());
            repo.spawn_set_index_text_job(path, new_index_text, Some(hunk_staging_operation_count), cx)
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Err(error)) = cx.background_spawn(recv).await {
                this.update(cx, |this, cx| {
                    if let Some(diff_state) = this.diffs.get(&buffer_id).cloned() {
                        diff_state.update(cx, |diff_state, cx| {
                            diff_state.clear_pending_index_edits_and_hunks(cx);
                        });
                    }
                    cx.emit(GitStoreEvent::IndexWriteError(error));
                })
                .ok();
            }
        })
        .detach();
    }
}
