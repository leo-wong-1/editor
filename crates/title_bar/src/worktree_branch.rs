use git::Branch;
use git::Worktree;
use git::status::GitSummary;
use git_ui_core::worktree_picker::WorktreePicker;
use gpui::AnyElement;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::FluentBuilder as _;
use gpui::IntoElement as _;
use gpui::ParentElement as _;
use gpui_shared_string::SharedString;
use icons::SvgIcon;
use project::git_store::Repository;
use ui::Button;
use ui::ButtonCommon as _;
use ui::ButtonSize;
use ui::Color;
use ui::Icon;
use ui::IconSize;
use ui::Label;
use ui::LabelCommon as _;
use ui::PopoverMenu;
use ui::Tooltip;
use ui::h_flex;

use crate::TitleBar;

const MAX_BRANCH_NAME_LENGTH: usize = 40;
const MAX_SHORT_SHA_LENGTH: usize = 8;

/// The branch icon, coloured by the repository's most pressing change kind.
fn branch_status_icon(status: GitSummary) -> (SvgIcon, Color) {
    let tracked = status.index + status.worktree;
    if status.conflict > 0 {
        (icons::WARNING, Color::VersionControlConflict)
    } else if tracked.modified > 0 {
        (icons::SQUARE_DOT, Color::VersionControlModified)
    } else if tracked.added > 0 || status.untracked > 0 {
        (icons::SQUARE_PLUS, Color::VersionControlAdded)
    } else if tracked.deleted > 0 {
        (icons::SQUARE_MINUS, Color::VersionControlDeleted)
    } else {
        (icons::GIT_BRANCH, Color::Muted)
    }
}

/// The worktree picker's label: the worktree being created or loaded while
/// that is in progress, else the linked worktree's name, or "main".
fn worktree_display_label(
    linked_worktree_name: Option<SharedString>,
    creation: Option<&SharedString>,
    is_switch: bool,
) -> SharedString {
    match creation {
        Some(name) if is_switch => format!("Loading {name}…").into(),
        Some(name) => format!("Creating {name}…").into(),
        None => linked_worktree_name.unwrap_or_else(|| "main".into()),
    }
}

/// A text button in the window header: the mode switch track's height, the tab label's
/// size, and a muted 14px leading icon, so the project name, worktree and
/// branch read as one row with the header's icon buttons. While its menu is
/// open its label is accent, with no fill: a fill only ever means hover.
pub(crate) fn header_text_button(id: &'static str, label: impl Into<SharedString>) -> Button {
    Button::new(id, label).size(ButtonSize::Medium).height(workspace::TOP_ROW_BUTTON_SIZE.into()).tab_index(0_isize)
}

impl TitleBar {
    /// The worktree and branch pickers, after the project name, as
    /// `worktree / branch`. `None` when the workspace is gone.
    pub(crate) fn render_worktree_and_branch(
        &self,
        repository: Entity<Repository>,
        linked_worktree_name: Option<SharedString>,
        cx: &Context<TitleBar>,
    ) -> Option<AnyElement> {
        let workspace = self.workspace.upgrade()?;

        let (branch_name, status_icon, is_detached_head) = {
            let repo = repository.read(cx);
            let branch_name = repo
                .branch
                .as_ref()
                .map(|branch| util::truncate_and_trailoff(branch.name(), MAX_BRANCH_NAME_LENGTH))
                .or_else(|| {
                    repo.head_commit
                        .as_ref()
                        .map(|commit| commit.sha.chars().take(MAX_SHORT_SHA_LENGTH).collect::<String>())
                });
            (branch_name, branch_status_icon(repo.status_summary()), repo.branch.is_none())
        };

        let worktree_button = {
            let creation = workspace.read(cx).active_worktree_creation();
            let is_creating = creation.label.is_some();
            let worktree_label = linked_worktree_name.clone().unwrap_or_else(|| "main".into());
            let label = worktree_display_label(linked_worktree_name, creation.label.as_ref(), creation.is_switch);
            let project = self.project.clone();
            let workspace_handle = workspace.downgrade();
            PopoverMenu::new("worktree-picker-menu")
                .menu(move |window, cx| {
                    Some(cx.new(|cx| WorktreePicker::new(project.clone(), workspace_handle.clone(), window, cx)))
                })
                .trigger_with_tooltip(
                    header_text_button("worktree_picker_trigger", label)
                        .color(Color::Muted)
                        .loading(is_creating)
                        .start_icon(Icon::new(icons::GIT_WORKTREE).size(IconSize::Small).color(Color::Muted)),
                    move |_window, cx| {
                        Tooltip::with_meta(
                            "Worktree",
                            Some(&Worktree),
                            format!("Currently In Use: {worktree_label}"),
                            cx,
                        )
                    },
                )
                .anchor(gpui::Anchor::TopLeft)
        };

        let branch_picker = branch_name.map(|branch_name| {
            let tooltip_meta = if is_detached_head {
                format!("Detached HEAD: {branch_name}")
            } else {
                format!("Currently Checked Out: {branch_name}")
            };
            let (icon, icon_color) = status_icon;
            let trigger = if is_detached_head {
                header_text_button("project_branch_trigger", "Create Branch")
                    .start_icon(Icon::new(icons::GIT_BRANCH_PLUS).size(IconSize::Small).color(Color::Muted))
            } else {
                header_text_button("project_branch_trigger", branch_name)
                    .color(Color::Muted)
                    .start_icon(Icon::new(icon).size(IconSize::Small).color(icon_color))
            };
            PopoverMenu::new("branch-menu")
                .menu(move |window, cx| {
                    git_ui_core::build_branch_picker(workspace.downgrade(), Some(repository.clone()), window, cx)
                })
                .trigger_with_tooltip(trigger, move |_window, cx| {
                    Tooltip::with_meta("Branch & Stash", Some(&Branch), tooltip_meta.clone(), cx)
                })
                .anchor(gpui::Anchor::TopLeft)
        });

        Some(
            h_flex()
                .child(worktree_button)
                .when_some(branch_picker, |this, branch_picker| {
                    this.child(Label::new("/").color(Color::Muted).alpha(0.4)).child(branch_picker)
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use git::status::GitSummary;
    use git::status::TrackedSummary;
    use gpui_shared_string::SharedString;
    use ui::Color;

    use super::branch_status_icon;
    use super::worktree_display_label;

    #[test]
    fn branch_status_icon_works() {
        assert_eq!(branch_status_icon(GitSummary::UNCHANGED), (icons::GIT_BRANCH, Color::Muted));
        assert_eq!(branch_status_icon(GitSummary::UNTRACKED), (icons::SQUARE_PLUS, Color::VersionControlAdded));
        let modified = GitSummary {
            worktree: TrackedSummary { modified: 1, ..TrackedSummary::UNCHANGED },
            ..GitSummary::UNCHANGED
        };
        assert_eq!(branch_status_icon(modified), (icons::SQUARE_DOT, Color::VersionControlModified));
        let deleted =
            GitSummary { index: TrackedSummary { deleted: 1, ..TrackedSummary::UNCHANGED }, ..GitSummary::UNCHANGED };
        assert_eq!(branch_status_icon(deleted), (icons::SQUARE_MINUS, Color::VersionControlDeleted));
        // A conflict outranks every other change.
        assert_eq!(
            branch_status_icon(GitSummary::CONFLICT + modified),
            (icons::WARNING, Color::VersionControlConflict)
        );
    }

    #[test]
    fn worktree_display_label_works() {
        assert_eq!(worktree_display_label(None, None, false), SharedString::from("main"));
        assert_eq!(worktree_display_label(Some("feature".into()), None, false), SharedString::from("feature"));
        let name = SharedString::from("next");
        assert_eq!(worktree_display_label(None, Some(&name), false), SharedString::from("Creating next…"));
        assert_eq!(
            worktree_display_label(Some("feature".into()), Some(&name), true),
            SharedString::from("Loading next…")
        );
    }
}
