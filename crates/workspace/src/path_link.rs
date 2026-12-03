use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use gpui::App;
use gpui::AppContext as _;
use gpui::Entity;
use gpui::Task;
use gpui::WeakEntity;
use itertools::Itertools as _;
use path::rel_path::RelPath;
use util::paths::PathWithPosition;
use util::paths::normalize_lexically;
use worktree::Entry;
use worktree::Worktree;

use crate::Workspace;

/// How a path-like string gets matched against files by [`resolve_open_target`].
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum PathMatching {
    /// Only exact matches (absolute, `cwd`-relative, or worktree-root-relative), so broken document links resolve to `None`.
    Exact,
    /// Additionally guess terminal-output paths: strip git diff `a/`/`b/` prefixes and scan worktrees for trailing path matches.
    Heuristic,
}

#[derive(Debug, Clone)]
pub enum OpenTarget {
    Worktree(PathWithPosition, Entry),
    Path(PathWithPosition, bool),
}

impl OpenTarget {
    pub fn is_file(&self) -> bool {
        match self {
            OpenTarget::Worktree(_, entry, ..) => entry.is_file(),
            OpenTarget::Path(_, is_dir, ..) => !is_dir,
        }
    }

    pub const fn is_dir(&self) -> bool {
        match self {
            OpenTarget::Worktree(_, entry, ..) => entry.is_dir(),
            OpenTarget::Path(_, is_dir, ..) => *is_dir,
        }
    }

    pub const fn path(&self) -> &PathWithPosition {
        match self {
            OpenTarget::Worktree(path, ..) => path,
            OpenTarget::Path(path, ..) => path,
        }
    }
}

pub fn resolve_open_target(
    workspace: &WeakEntity<Workspace>,
    matching: PathMatching,
    maybe_path: &str,
    cwd: Option<&Path>,
    cx: &App,
) -> Task<Option<OpenTarget>> {
    let Some(workspace) = workspace.upgrade() else {
        return Task::ready(None);
    };

    let mut potential_paths = Vec::new();
    let original_path = PathWithPosition::from_path(PathBuf::from(maybe_path));
    let path_with_position = PathWithPosition::parse_str(maybe_path);
    let worktree_candidates = workspace
        .read(cx)
        .worktrees(cx)
        .sorted_by_key(|worktree| {
            let worktree_root = worktree.read(cx).abs_path();
            match cwd.and_then(|cwd| worktree_root.strip_prefix(cwd).ok()) {
                Some(cwd_child) => cwd_child.components().count(),
                None => usize::MAX,
            }
        })
        .collect::<Vec<_>>();

    let prefixes_to_strip: &[&str] = match matching {
        PathMatching::Heuristic => &["a", "b", "."],
        PathMatching::Exact => &["."],
    };
    for prefix_str in prefixes_to_strip {
        if let Ok(stripped) = original_path.path.strip_prefix(prefix_str) {
            potential_paths.push(PathWithPosition {
                path: stripped.to_owned(),
                row: original_path.row,
                column: original_path.column,
            });
        }
        if let Ok(stripped) = path_with_position.path.strip_prefix(prefix_str) {
            potential_paths.push(PathWithPosition {
                path: stripped.to_owned(),
                row: path_with_position.row,
                column: path_with_position.column,
            });
        }
    }

    let insert_both_paths = original_path != path_with_position;
    potential_paths.insert(0, original_path);
    if insert_both_paths {
        potential_paths.insert(1, path_with_position);
    }

    let mut worktree_paths_to_check = Vec::new();
    let mut is_cwd_in_worktree = false;
    let mut open_target = None;
    'worktree_loop: for worktree in &worktree_candidates {
        let worktree_root = worktree.read(cx).abs_path();
        let mut paths_to_check = Vec::with_capacity(potential_paths.len());
        let relative_cwd = cwd
            .and_then(|cwd| cwd.strip_prefix(&worktree_root).ok())
            .and_then(|cwd| RelPath::new(cwd).ok())
            .and_then(|cwd_stripped| {
                (cwd_stripped.as_ref() != RelPath::empty()).then(|| {
                    is_cwd_in_worktree = true;
                    cwd_stripped
                })
            });

        for path_with_position in &potential_paths {
            let path_to_check = if worktree_root.ends_with(&path_with_position.path) {
                let root_path_with_position = PathWithPosition {
                    path: worktree_root.to_path_buf(),
                    row: path_with_position.row,
                    column: path_with_position.column,
                };
                match worktree.read(cx).root_entry() {
                    Some(root_entry) => {
                        open_target = Some(OpenTarget::Worktree(root_path_with_position, root_entry.clone()));
                        break 'worktree_loop;
                    }
                    None => root_path_with_position,
                }
            } else {
                PathWithPosition {
                    path: path_with_position
                        .path
                        .strip_prefix(&worktree_root)
                        .unwrap_or(&path_with_position.path)
                        .to_owned(),
                    row: path_with_position.row,
                    column: path_with_position.column,
                }
            };

            let normalized_path = if path_to_check.path.is_relative() {
                relative_cwd.as_ref().and_then(|relative_cwd| {
                    let joined = relative_cwd.as_ref().as_std_path().join(&path_to_check.path);
                    let path = normalize_lexically(&joined).ok()?;
                    RelPath::new(&path).ok().map(|x| x.into_owned())
                })
            } else {
                None
            };
            let original_path = RelPath::new(&path_to_check.path).ok();

            if !worktree.read(cx).is_single_file()
                && let Some(entry) =
                    normalized_path.as_ref().and_then(|path| worktree.read(cx).entry_for_path(path)).or_else(|| {
                        let path = original_path.as_ref()?;
                        worktree.read(cx).entry_for_path(path.as_ref())
                    })
            {
                open_target = Some(OpenTarget::Worktree(
                    PathWithPosition {
                        path: worktree.read(cx).absolutize(&entry.path),
                        row: path_to_check.row,
                        column: path_to_check.column,
                    },
                    entry.clone(),
                ));
                break 'worktree_loop;
            }

            paths_to_check.push(path_to_check);
        }

        if !paths_to_check.is_empty() {
            worktree_paths_to_check.push((worktree.clone(), paths_to_check));
        }
    }

    if open_target.is_some() && is_cwd_in_worktree {
        return Task::ready(open_target);
    }

    let project = workspace.read(cx).project().clone();
    let fs_paths_to_check = local_paths_to_check(&potential_paths, matching, cwd, &worktree_candidates, cx);
    let fs = Arc::clone(project.read(cx).fs());
    let background_resolution_task = cx.background_spawn(async move {
        for mut path_to_check in fs_paths_to_check {
            if let Some(fs_path_to_check) = fs.canonicalize(&path_to_check.path).await.ok()
                && let Some(metadata) = fs.metadata(&fs_path_to_check).await.ok().flatten()
            {
                if open_target.as_ref().is_none_or(|open_target| open_target.path().path != fs_path_to_check) {
                    path_to_check.path = fs_path_to_check;
                    return Some(OpenTarget::Path(path_to_check, metadata.is_dir));
                }

                break;
            }
        }

        open_target
    });

    cx.spawn(async move |cx| {
        if let Some(open_target) = background_resolution_task.await {
            return Some(open_target);
        }

        // An inexact path must not resolve to an unrelated file sharing its trailing components.
        if matching == PathMatching::Exact {
            return None;
        }

        let worktree_paths_to_check = worktree_paths_to_check
            .into_iter()
            .map(|(worktree, paths_to_check)| {
                let paths_to_check = paths_to_check
                    .into_iter()
                    .filter_map(|path_with_position| {
                        let path = RelPath::new(&path_with_position.path).ok()?.into_owned();
                        Some((path_with_position, path))
                    })
                    .collect::<Vec<_>>();
                (worktree.read_with(cx, |worktree, _| worktree.snapshot()), paths_to_check)
            })
            .collect::<Vec<_>>();
        cx.background_spawn(async move {
            for (snapshot, paths_to_check) in worktree_paths_to_check {
                let traversal = snapshot.traverse_from_path(true, true, false, RelPath::empty());
                for entry in traversal {
                    if let Some(path_with_position) = paths_to_check
                        .iter()
                        .find_map(|(path_with_position, path)| entry.path.ends_with(path).then_some(path_with_position))
                    {
                        return Some(OpenTarget::Worktree(
                            PathWithPosition {
                                path: snapshot.absolutize(&entry.path),
                                row: path_with_position.row,
                                column: path_with_position.column,
                            },
                            entry.clone(),
                        ));
                    }
                }
            }
            None
        })
        .await
    })
}

fn local_paths_to_check(
    potential_paths: &[PathWithPosition],
    matching: PathMatching,
    cwd: Option<&Path>,
    worktree_candidates: &[Entity<Worktree>],
    cx: &App,
) -> Vec<PathWithPosition> {
    cwd.iter()
        .flat_map(|cwd| {
            potential_paths.iter().filter(|&path_to_check| path_to_check.path.is_relative()).map(|path_to_check| {
                PathWithPosition {
                    path: cwd.join(&path_to_check.path),
                    row: path_to_check.row,
                    column: path_to_check.column,
                }
            })
        })
        .chain(potential_paths.iter().flat_map(|path_to_check| {
            let mut paths_to_check = Vec::new();
            let maybe_path = &path_to_check.path;
            if maybe_path.starts_with("~") {
                if let Ok(stripped_maybe_path) = maybe_path.strip_prefix("~") {
                    paths_to_check.push(PathWithPosition {
                        path: util::paths::home_dir().join(stripped_maybe_path),
                        row: path_to_check.row,
                        column: path_to_check.column,
                    });
                }
            } else {
                if maybe_path.is_absolute() || matching == PathMatching::Heuristic {
                    paths_to_check.push(PathWithPosition {
                        path: maybe_path.clone(),
                        row: path_to_check.row,
                        column: path_to_check.column,
                    });
                }
                if maybe_path.is_relative() {
                    for worktree in worktree_candidates {
                        if !worktree.read(cx).is_single_file() {
                            paths_to_check.push(PathWithPosition {
                                path: worktree.read(cx).abs_path().join(maybe_path),
                                row: path_to_check.row,
                                column: path_to_check.column,
                            });
                        }
                    }
                }
            }
            paths_to_check
        }))
        .collect()
}
