use gpui::AnyElement;
use gpui::App;
use gpui::FluentBuilder as _;
use gpui::IntoElement;
use gpui::ParentElement;
use gpui::RenderOnce;
use gpui::Styled as _;
use gpui::Window;
use gpui::div;

use crate::Color;
use crate::Icon;
use crate::IconSize;
use crate::h_flex;
use crate::styles::Severity;

/// Banners provide informative and brief messages without interrupting the user.
/// This component offers four severity levels that can be used depending on the message.
#[derive(IntoElement)]
pub struct Banner {
    severity: Severity,
    children: Vec<AnyElement>,
    action_slot: Option<AnyElement>,
    wrap_content: bool,
}

impl Default for Banner {
    fn default() -> Self {
        Self::new()
    }
}

impl Banner {
    /// Creates a new `Banner` component with default styling.
    pub const fn new() -> Self {
        Self { severity: Severity::Info, children: Vec::new(), action_slot: None, wrap_content: false }
    }

    /// Sets the severity of the banner.
    pub const fn severity(mut self, severity: Severity) -> Self {
        self.severity = severity;
        self
    }
}

impl ParentElement for Banner {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Banner {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let banner = h_flex()
            .min_w_0()
            .py_0p5()
            .gap_1p5()
            .when(self.wrap_content, |this| this.flex_wrap())
            .justify_between()
            .rounded_sm()
            .border_1();

        let (icon, icon_color, bg_color, border_color) = match self.severity {
            Severity::Info => (
                icons::INFO,
                Color::Muted,
                theme::theme().status().info_background.opacity(0.5),
                theme::theme().colors().border.opacity(0.5),
            ),
            Severity::Success => (
                icons::CHECK,
                Color::Success,
                theme::theme().status().success.opacity(0.1),
                theme::theme().status().success.opacity(0.2),
            ),
            Severity::Warning => (
                icons::WARNING,
                Color::Warning,
                theme::theme().status().warning_background.opacity(0.5),
                theme::theme().status().warning_border.opacity(0.4),
            ),
            Severity::Error => (
                icons::X_CIRCLE,
                Color::Error,
                theme::theme().status().error.opacity(0.1),
                theme::theme().status().error.opacity(0.2),
            ),
        };

        let mut banner = banner.bg(bg_color).border_color(border_color);

        let icon_and_child = h_flex()
            .items_start()
            .min_w_0()
            .flex_1()
            .gap_1p5()
            .child(
                h_flex()
                    .h(window.line_height())
                    .flex_shrink_0()
                    .child(Icon::new(icon).size(IconSize::XSmall).color(icon_color)),
            )
            .child(div().min_w_0().flex_1().children(self.children));

        if let Some(action_slot) = self.action_slot {
            banner = banner.pl_2().pr_1().child(icon_and_child).child(action_slot);
        } else {
            banner = banner.px_2().child(icon_and_child);
        }

        banner
    }
}
