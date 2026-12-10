use gpui::Context;
use gpui::Entity;
use gpui::FluentBuilder as _;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::SharedString;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::Window;
use gpui::div;
use path::PathExt as _;
use project::Project;
use project::ProjectPath;
use ui::ButtonSize;
use ui::Color;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::Tooltip;
use ui::h_flex;
use workspace::StatusItemView;
use workspace::Workspace;
use workspace::item::ItemHandle;
use workspace::pane::RevealInProjectPanel;

/// The active file's path in the status bar; a click reveals it in the project panel.
pub(crate) struct ActiveFilePath {
    project: Entity<Project>,
    path: Option<ProjectPath>,
    // Directory (with its trailing slash) and file name.
    shown: Option<(SharedString, SharedString)>,
}

impl ActiveFilePath {
    pub(crate) fn new(workspace: &Workspace) -> Self {
        Self { project: workspace.project().clone(), path: None, shown: None }
    }

    fn reveal(&self, cx: &mut Context<Self>) {
        let Some(path) = &self.path else {
            return;
        };
        self.project.update(cx, |project, cx| {
            if let Some(entry) = project.entry_for_path(path, cx) {
                cx.emit(project::Event::RevealInProjectPanel(entry.id));
            }
        });
    }
}

impl Render for ActiveFilePath {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().min_w_0().when_some(self.shown.clone(), |el, (directory, file_name)| {
            el.child(
                h_flex()
                    .id("active-file-path")
                    .min_w_0()
                    .h(ButtonSize::Default.rems())
                    .px_1()
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::theme().colors().ghost_element_hover))
                    .tab_index(0_isize)
                    .when(!directory.is_empty(), |this| {
                        this.child(Label::new(directory).size(LabelSize::Small).color(Color::Muted).truncate_start())
                    })
                    .child(div().flex_none().child(Label::new(file_name).size(LabelSize::Small)))
                    .on_click(cx.listener(|this, _, _, cx| this.reveal(cx)))
                    .tooltip(|_, cx| {
                        Tooltip::for_action("Reveal in Project Panel", &RevealInProjectPanel::default(), cx)
                    }),
            )
        })
    }
}

impl StatusItemView for ActiveFilePath {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = active_pane_item.and_then(|item| item.project_path(cx));
        let shown = path.as_ref().and_then(|path| {
            let project = self.project.read(cx);
            let worktree = project.worktree_for_id(path.worktree_id, cx)?.read(cx);
            let text = if worktree.is_visible() {
                let several_roots = project.visible_worktrees(cx).nth(1).is_some();
                worktree_path(several_roots.then(|| worktree.root_name_str()), path.path.as_unix_str())
            } else {
                worktree.absolutize(&path.path).compact().to_string_lossy().into_owned()
            };
            let (directory, file_name) = split_file_name(&text);
            Some((SharedString::from(directory.to_owned()), SharedString::from(file_name.to_owned())))
        });
        // Runs on every pane notify, so only redraw the status bar on a change.
        if shown != self.shown || path != self.path {
            self.path = path;
            self.shown = shown;
            cx.notify();
        }
    }
}

/// The worktree-relative path, under the root's name when given (several roots are open).
fn worktree_path(root_name: Option<&str>, relative_path: &str) -> String {
    match root_name {
        Some(root_name) if relative_path.is_empty() => root_name.to_owned(),
        Some(root_name) => format!("{root_name}/{relative_path}"),
        None => relative_path.to_owned(),
    }
}

/// Splits after the last `/`, so the directory keeps its trailing slash.
fn split_file_name(path: &str) -> (&str, &str) {
    path.rfind('/').map_or(("", path), |slash| path.split_at(slash + 1))
}

#[cfg(test)]
mod tests {
    use super::split_file_name;
    use super::worktree_path;

    #[test]
    fn worktree_path_adds_root_name() {
        assert_eq!(worktree_path(None, "crates/util/src/lib.rs"), "crates/util/src/lib.rs");
        assert_eq!(worktree_path(Some("editor"), "crates/lib.rs"), "editor/crates/lib.rs");
        assert_eq!(worktree_path(Some("notes.txt"), ""), "notes.txt");
    }

    #[test]
    fn split_file_name_keeps_trailing_slash() {
        assert_eq!(split_file_name("crates/util/src/lib.rs"), ("crates/util/src/", "lib.rs"));
        assert_eq!(split_file_name("Cargo.toml"), ("", "Cargo.toml"));
        assert_eq!(split_file_name("~/notes/todo.md"), ("~/notes/", "todo.md"));
    }
}
