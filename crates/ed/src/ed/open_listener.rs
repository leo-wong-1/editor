use std::path::Path;

use editor::Editor;
use exception::Exception;
use exception::exception;
use fs::Fs;
use futures::channel::mpsc;
use futures::channel::mpsc::UnboundedReceiver;
use futures::channel::mpsc::UnboundedSender;
use git_ui::multi_diff_view::MultiDiffView;
use git_ui_core::file_diff_view::FileDiffView;
use gpui::AsyncApp;
use gpui::EntityId;
use gpui::Global;
use gpui::WindowHandle;
use path::PathWithPosition;
use workspace::OpenResult;
use workspace::Workspace;
use workspace::item::ItemHandle;

#[derive(Default, Debug)]
pub(crate) struct OpenRequest {
    pub(crate) open_paths: Vec<String>,
    pub(crate) diff_paths: Vec<[String; 2]>,
    pub(crate) diff_all: bool,
}

impl OpenRequest {
    pub(crate) fn parse(request: RawOpenRequest) -> Self {
        let mut this = Self { diff_paths: request.diff_paths, diff_all: request.diff_all, ..Default::default() };

        for url in request.urls {
            if let Some(file) = url.strip_prefix("file://") {
                this.parse_file_path(file);
            } else {
                log::error!("unhandled url: {url}");
            }
        }

        this
    }

    fn parse_file_path(&mut self, file: &str) {
        match percent_encoding::percent_decode_str(file).decode_utf8() {
            Ok(decoded) => self.open_paths.push(decoded.into_owned()),
            Err(error) => log::error!("{error:#}"),
        }
    }
}

#[derive(Clone)]
pub(crate) struct OpenListener(UnboundedSender<RawOpenRequest>);

#[derive(Default)]
pub(crate) struct RawOpenRequest {
    pub(crate) urls: Vec<String>,
    pub(crate) diff_paths: Vec<[String; 2]>,
    pub(crate) diff_all: bool,
}

impl Global for OpenListener {}

impl OpenListener {
    pub(crate) fn new() -> (Self, UnboundedReceiver<RawOpenRequest>) {
        let (tx, rx) = mpsc::unbounded();
        (OpenListener(tx), rx)
    }

    pub(crate) fn open(&self, request: RawOpenRequest) {
        if let Err(error) =
            self.0.unbounded_send(request).map_err(|error| exception!(source = error, "no listener for open requests"))
        {
            log::error!("{error:#}");
        }
    }
}

pub(crate) async fn open_paths_with_positions(
    path_positions: &[PathWithPosition],
    diff_paths: &[[String; 2]],
    diff_all: bool,
    open_options: workspace::OpenOptions,
    cx: &mut AsyncApp,
) -> Result<(WindowHandle<Workspace>, Vec<Option<Result<Box<dyn ItemHandle>, Exception>>>), Exception> {
    let paths = path_positions.iter().map(|path_with_position| path_with_position.path.clone()).collect::<Vec<_>>();

    let fs = cx.update(|cx| Fs::global(cx));
    let active_before_open = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .filter_map(|window| window.downcast::<Workspace>()?.entity(cx).ok())
            .filter_map(|workspace| workspace.read(cx).active_item_id(cx))
            .collect::<Vec<_>>()
    });
    let OpenResult { window, opened_items: mut items, .. } =
        cx.update(|cx| workspace::open_paths(&paths, open_options, cx)).await?;

    if diff_all && !diff_paths.is_empty() {
        let mut diff_pairs = Vec::with_capacity(diff_paths.len());
        for diff_pair in diff_paths {
            let parsed = derive_paths_with_position(fs.as_ref(), diff_pair).await;
            let (Some(old_parsed), Some(new_parsed)) = (parsed.first(), parsed.get(1)) else {
                continue;
            };
            diff_pairs
                .push([old_parsed.path.to_string_lossy().into_owned(), new_parsed.path.to_string_lossy().into_owned()]);
        }
        if let Ok(diff_view) =
            window.update(cx, |workspace, window, cx| MultiDiffView::open(diff_pairs, workspace, window, cx))
        {
            match diff_view.await {
                Ok(diff_view) => items.push(Some(Ok(Box::new(diff_view)))),
                Err(error) => log::error!("{error:#}"),
            }
        }
    } else {
        let workspace_weak = window.entity(cx)?.downgrade();
        let canonicalize = async |parsed: &PathWithPosition| {
            fs.canonicalize(&parsed.path)
                .await
                .map_err(|error| exception!(source = error, "opening --diff path {:?}", parsed.path))
        };
        for diff_pair in diff_paths {
            let parsed = derive_paths_with_position(fs.as_ref(), diff_pair).await;
            let (Some(old_parsed), Some(new_parsed)) = (parsed.first(), parsed.get(1)) else {
                continue;
            };
            let (old_path, new_path) = match futures::join!(canonicalize(old_parsed), canonicalize(new_parsed)) {
                (Ok(old), Ok(new)) => (old, new),
                (old, new) => {
                    items.extend([old, new].into_iter().filter_map(Result::err).map(|err| Some(Err(err))));
                    continue;
                }
            };
            let target_position = new_parsed
                .row
                .map(|row| rope::Point::new(row.saturating_sub(1), new_parsed.column.unwrap_or(0).saturating_sub(1)));
            if let Ok(diff_view) = window.update(cx, |_, window, cx| {
                FileDiffView::open(old_path, new_path, target_position, workspace_weak.clone(), window, cx)
            }) {
                match diff_view.await {
                    Ok(diff_view) => items.push(Some(Ok(Box::new(diff_view)))),
                    Err(error) => log::error!("{error:#}"),
                }
            }
        }
    }

    for (item, path) in items.iter_mut().zip(&paths) {
        if let Some(Err(error)) = item {
            *error = exception!(source = error.clone(), "error opening {path:?}");
        }
    }

    let items_for_navigation =
        items.iter().map(|item| item.as_ref().and_then(|r| r.as_ref().ok()).cloned()).collect::<Vec<_>>();
    navigate_to_positions(&window, items_for_navigation, path_positions, active_before_open.as_slice(), cx);

    Ok((window, items))
}

fn navigate_to_positions(
    window: &WindowHandle<Workspace>,
    items: impl IntoIterator<Item = Option<Box<dyn ItemHandle>>>,
    positions: &[PathWithPosition],
    active_before_open: &[EntityId],
    cx: &mut AsyncApp,
) {
    for (item, path) in items.into_iter().zip(positions) {
        let Some(item) = item else {
            continue;
        };
        let Some(row) = path.row else {
            continue;
        };
        if let Some(active_editor) = item.downcast::<Editor>() {
            window
                .update(cx, |_, window, cx| {
                    active_editor.update(cx, |editor, cx| {
                        let row = row.saturating_sub(1);
                        let col = path.column.unwrap_or(0).saturating_sub(1);
                        let Some(buffer) = editor.buffer().read(cx).as_singleton() else {
                            return;
                        };
                        let buffer_snapshot = buffer.read(cx).snapshot();
                        let point = buffer_snapshot.point_from_external_input(row, col);
                        editor.go_to_opened_buffer_point(point, active_before_open, window, cx);
                    });
                })
                .ok();
        }
    }
}

pub(crate) async fn derive_paths_with_position(
    fs: &Fs,
    path_strings: impl IntoIterator<Item = impl AsRef<str>>,
) -> Vec<PathWithPosition> {
    let path_strings: Vec<_> = path_strings.into_iter().collect();
    let mut result = Vec::with_capacity(path_strings.len());
    for path_str in path_strings {
        let original_path = Path::new(path_str.as_ref());
        let mut parsed = PathWithPosition::parse_str(path_str.as_ref());

        // Prefer an existing path over parsing a position suffix, e.g. a folder `Test (3)`;
        // skipped on Windows for names with a colon, which NTFS does not allow.
        let has_colon = original_path.file_name().and_then(|name| name.to_str()).is_none_or(|name| name.contains(':'));

        if (!has_colon || !false)
            && parsed.row.is_some()
            && parsed.path != original_path
            && (fs.is_file(original_path).await || fs.is_dir(original_path).await)
        {
            parsed = PathWithPosition::from_path(original_path.to_path_buf());
        }

        if let Ok(canonicalized) = fs.canonicalize(&parsed.path).await {
            parsed.path = canonicalized;
        }

        result.push(parsed);
    }
    result
}
