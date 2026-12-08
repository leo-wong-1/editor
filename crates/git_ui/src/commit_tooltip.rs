use editor::hover_markdown_style;
use git::RepoPath;
use git::blame::BlameEntry;
use git::commit::ParsedCommitMessage;
use git::repository::CommitSummary;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Element as _;
use gpui::Entity;
use gpui::FluentBuilder as _;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::MouseButton;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::ScrollHandle;
use gpui::SharedString;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::WeakEntity;
use gpui::Window;
use gpui::div;
use gpui::relative;
use gpui::rems;
use markdown::Markdown;
use markdown::MarkdownElement;
use project::git_store::Repository;
use project::git_store::UnshallowState;
use time::OffsetDateTime;
use time::UtcOffset;
use ui::Button;
use ui::ButtonCommon as _;
use ui::ButtonStyle;
use ui::Chip;
use ui::Clickable as _;
use ui::Color;
use ui::CopyButton;
use ui::Disableable as _;
use ui::Divider;
use ui::Icon;
use ui::IconSize;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::LineHeightStyle;
use ui::Tooltip;
use ui::font;
use ui::h_flex;
use ui::tooltip_container;
use ui::v_flex;
use workspace::Workspace;

use crate::commit_view::CommitView;
use crate::commit_view::fetch_unshallow;

#[derive(Clone, Debug)]
pub(crate) struct CommitDetails {
    pub(crate) sha: SharedString,
    pub(crate) author_name: SharedString,
    pub(crate) author_email: SharedString,
    pub(crate) commit_time: OffsetDateTime,
    pub(crate) message: Option<ParsedCommitMessage>,
    pub(crate) tag_names: Vec<SharedString>,
    pub(crate) boundary: bool,
}

const MAX_COMMIT_TOOLTIP_TAG_CHIPS: usize = 2;

fn commit_tag_chips(tag_names: &[SharedString]) -> Option<impl IntoElement> {
    if tag_names.is_empty() {
        return None;
    }

    let (visible_tags, hidden_tags) = tag_names.split_at(tag_names.len().min(MAX_COMMIT_TOOLTIP_TAG_CHIPS));

    Some(
        h_flex().max_w(relative(0.6)).gap_1().child(
            h_flex()
                .gap_1()
                .min_w_0()
                .children(visible_tags.iter().map(|tag_name| Chip::new(tag_name.clone()).truncate()))
                .when(!hidden_tags.is_empty(), |this| {
                    let hidden_tags = hidden_tags.to_vec();
                    this.child(Chip::new(format!("+{}", hidden_tags.len())).tooltip(Tooltip::element(
                        move |_window, _cx| {
                            v_flex()
                                .gap_1()
                                .children(hidden_tags.iter().enumerate().flat_map(|(ix, tag_name)| {
                                    let divider = (ix > 0).then(|| Divider::horizontal().into_any_element());
                                    let label = Label::new(tag_name.clone())
                                        .size(LabelSize::Small)
                                        .buffer_font()
                                        .into_any_element();
                                    divider.into_iter().chain([label])
                                }))
                                .into_any_element()
                        },
                    )))
                })
                .child(Divider::vertical()),
        ),
    )
}

pub(crate) struct CommitTooltip {
    commit: CommitDetails,
    scroll_handle: ScrollHandle,
    markdown: Entity<Markdown>,
    repository: Entity<Repository>,
    workspace: WeakEntity<Workspace>,
    /// The file the commit view scrolls to when opened from this tooltip.
    reveal_file: Option<RepoPath>,
}

/// The repository-relative file a blame entry belongs to, if its path is valid.
pub(crate) fn blamed_repo_path(blame: &BlameEntry) -> Option<RepoPath> {
    RepoPath::new(&blame.filename).ok()
}

impl CommitTooltip {
    pub(crate) fn blame_entry(
        blame: &BlameEntry,
        details: Option<ParsedCommitMessage>,
        tag_names: Vec<SharedString>,
        repository: Entity<Repository>,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let commit_time = blame
            .committer_time
            .and_then(|t| OffsetDateTime::from_unix_timestamp(t).ok())
            .unwrap_or_else(OffsetDateTime::now_utc);

        let mut tooltip = Self::new(
            CommitDetails {
                sha: blame.sha.to_string().into(),
                commit_time,
                author_name: blame.author.clone().unwrap_or_else(|| "<no name>".to_owned()).into(),
                author_email: blame.author_mail.clone().unwrap_or_default().into(),
                message: details,
                tag_names,
                boundary: blame.boundary,
            },
            repository,
            workspace,
            cx,
        );
        tooltip.reveal_file = blamed_repo_path(blame);
        tooltip
    }

    pub(crate) fn new(
        commit: CommitDetails,
        repository: Entity<Repository>,
        workspace: WeakEntity<Workspace>,
        cx: &mut Context<Self>,
    ) -> Self {
        let markdown = cx.new(|cx| {
            Markdown::new(commit.message.as_ref().map_or_default(|message| message.message.clone()), None, None, cx)
        });
        Self { commit, repository, workspace, scroll_handle: ScrollHandle::new(), markdown, reveal_file: None }
    }
}

impl Render for CommitTooltip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let author = self.commit.author_name.clone();

        let author_email = self.commit.author_email.clone();

        let short_commit_id = self
            .commit
            .sha
            .get(0..git::SHORT_SHA_LENGTH)
            .map_or_else(|| self.commit.sha.clone(), |sha| sha.to_owned().into());
        let full_sha = self.commit.sha.to_string();
        let local_offset = UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC);
        let absolute_timestamp = time_format::format_localized_timestamp(
            self.commit.commit_time,
            OffsetDateTime::now_utc(),
            local_offset,
            time_format::TimestampFormat::MediumAbsolute,
        );
        let markdown_style = { hover_markdown_style(window) };

        let message = self.commit.message.as_ref().map_or_else(
            || "<no commit message>".into_any(),
            |_| {
                MarkdownElement::new(self.markdown.clone(), markdown_style)
                    .scroll_handle(self.scroll_handle.clone())
                    .into_any()
            },
        );

        let tag_names = self.commit.tag_names.clone();

        let ui_font_size = font::ui_font_size(cx);
        let message_max_height = window.line_height() * 12 + (ui_font_size / 0.4);
        let repo = self.repository.clone();
        let workspace = self.workspace.clone();
        let reveal_file = self.reveal_file.clone();
        let commit_summary = CommitSummary {
            sha: self.commit.sha.clone(),
            subject: self.commit.message.as_ref().map_or_else(SharedString::default, |message| {
                message.message.split('\n').next().expect("split yields at least one item").trim_end().to_owned().into()
            }),
            commit_timestamp: self.commit.commit_time.unix_timestamp(),
            author_name: self.commit.author_name.clone(),
            has_parent: false,
        };
        let boundary_notice = self
            .commit
            .boundary
            .then(|| shallow_boundary_notice(self.repository.clone(), self.workspace.clone(), window, cx))
            .flatten();

        tooltip_container(cx, move |this, _| {
            this.occlude()
                .on_mouse_move(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    v_flex()
                        .w(rems(30.))
                        .child(
                            h_flex()
                                .pb_1()
                                .gap_2()
                                .overflow_x_hidden()
                                .flex_wrap()
                                .child(author)
                                .when(!author_email.is_empty(), |this| {
                                    this.child(div().text_color(theme::theme().colors().text_muted).child(author_email))
                                })
                                .border_b_1()
                                .border_color(theme::theme().colors().border_variant),
                        )
                        .children(boundary_notice)
                        .child(
                            div()
                                .id("inline-blame-commit-message")
                                .track_scroll(&self.scroll_handle)
                                .py_1p5()
                                .max_h(message_max_height)
                                .overflow_y_scroll()
                                .child(message),
                        )
                        .child(
                            h_flex()
                                .text_color(theme::theme().colors().text_muted)
                                .w_full()
                                .justify_between()
                                .pt_1()
                                .gap_1()
                                .flex_wrap()
                                .border_t_1()
                                .border_color(theme::theme().colors().border_variant)
                                .child(absolute_timestamp)
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .min_w_0()
                                        .children(commit_tag_chips(&tag_names))
                                        .child(
                                            Button::new("commit-sha-button", short_commit_id.clone())
                                                .color(Color::Muted)
                                                .start_icon(
                                                    Icon::new(icons::FILE_GIT)
                                                        .size(IconSize::Small)
                                                        .color(Color::Muted),
                                                )
                                                .on_click(move |_, window, cx| {
                                                    CommitView::open_revealing(
                                                        commit_summary.sha.to_string(),
                                                        repo.downgrade(),
                                                        workspace.clone(),
                                                        reveal_file.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                    cx.stop_propagation();
                                                }),
                                        )
                                        .child(Divider::vertical())
                                        .child(CopyButton::new("copy-commit-sha", full_sha).tooltip_label("Copy SHA")),
                                ),
                        ),
                )
        })
    }
}

fn shallow_boundary_notice(
    repository: Entity<Repository>,
    workspace: WeakEntity<Workspace>,
    window: &Window,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    let unshallow_state = repository.read(cx).unshallow_state();
    if unshallow_state == UnshallowState::Unshallowed {
        return None;
    }
    let in_flight = unshallow_state == UnshallowState::InProgress;
    let icon_width = rems(1.).to_pixels(window.rem_size());
    Some(
        v_flex()
            .py_1()
            .gap_2()
            .border_b_1()
            .border_color(theme::theme().colors().border_variant)
            .child(
                h_flex()
                    .gap_2()
                    .items_start()
                    .child(
                        h_flex().w(icon_width).justify_center().child(
                            Icon::new(icons::WARNING)
                                .size(IconSize::Small)
                                .color(Color::Warning),
                        ),
                    )
                    .child(
                        div().flex_1().min_w_0().child(
                            Label::new(
                                "Shallow clone boundary: earlier history is missing, so these lines may come from an older commit.",
                            )
                            .size(LabelSize::Small)
                            .line_height_style(LineHeightStyle::UiLabel),
                        ),
                    ),
            )
            .child(
                    h_flex()
                        .gap_2()
                        .child(div().w(icon_width))
                        .child(
                            Button::new(
                                "fetch-unshallow",
                                if in_flight {
                                    "Fetching…"
                                } else {
                                    "Fetch Missing History"
                                },
                            )
                            .style(ButtonStyle::Outlined)
                            .label_size(LabelSize::Small)
                            .disabled(in_flight)
                            .tooltip(Tooltip::text(
                                "Run `git fetch --unshallow` to download the full history",
                            ))
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                let task = fetch_unshallow(
                                    repository.clone(),
                                    workspace.clone(),
                                    window,
                                    cx,
                                );
                                cx.spawn(async move |_| {
                                    if let Err(error) = task.await {
                                        log::error!("{error:#}");
                                    }
                                })
                                .detach();
                            }),
                        ),
            ),
    )
}

#[cfg(test)]
mod tests {
    use git::RepoPath;
    use git::blame::BlameEntry;

    use super::blamed_repo_path;

    fn blame_entry(filename: &str) -> BlameEntry {
        BlameEntry {
            sha: "0000000000000000000000000000000000000000".parse().unwrap(),
            range: 0..1,
            original_line_number: 1,
            author: None,
            author_mail: None,
            author_time: None,
            author_tz: None,
            committer_name: None,
            committer_email: None,
            committer_time: None,
            committer_tz: None,
            summary: None,
            previous: None,
            filename: filename.to_owned(),
            boundary: false,
        }
    }

    #[test]
    fn blamed_repo_path_works() {
        assert_eq!(blamed_repo_path(&blame_entry("src/main.rs")), Some(RepoPath::new("src/main.rs").unwrap()));
        assert_eq!(blamed_repo_path(&blame_entry("/abs/main.rs")), None);
    }
}
