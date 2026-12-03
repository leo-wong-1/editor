use gpui::AnyView;
use gpui::App;
use gpui::ClickEvent;
use gpui::ElementId;
use gpui::FluentBuilder as _;
use gpui::Hsla;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::RenderOnce;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::Window;
use gpui::div;
use gpui::px;
use gpui_shared_string::SharedString;

use crate::Color;
use crate::DynamicSpacing;
use crate::ElevationIndex;
use crate::Icon;
use crate::IconSize;
use crate::Label;
use crate::LabelCommon as _;
use crate::LabelSize;
use crate::ToggleState;
use crate::h_flex;

// TODO: Checkbox, CheckboxWithLabel, and Switch could all be
// restructured to use a ToggleLike, similar to Button/Buttonlike, Label/Labellike

/// The visual style of a toggle.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
enum ToggleStyle {
    /// Toggle has a transparent background.
    #[default]
    Ghost,
    /// Toggle has a filled background based on the
    /// elevation index of the parent container.
    ElevationBased(ElevationIndex),
}

/// # Checkbox
///
/// Checkboxes are used for multiple choices, not for mutually exclusive choices.
/// Each checkbox works independently from other checkboxes in the list,
/// therefore checking an additional box does not affect any other selections.
#[derive(IntoElement)]
pub struct Checkbox {
    id: ElementId,
    toggle_state: ToggleState,
    style: ToggleStyle,
    disabled: bool,
    placeholder: bool,
    filled: bool,
    visualization: bool,
    label: Option<SharedString>,
    label_size: LabelSize,
    label_color: Color,
    #[allow(clippy::type_complexity)]
    tooltip: Option<Box<dyn Fn(&mut Window, &mut App) -> AnyView>>,
    #[allow(clippy::type_complexity)]
    on_click: Option<Box<dyn Fn(&ToggleState, &ClickEvent, &mut Window, &mut App) + 'static>>,
}

impl Checkbox {
    /// Creates a new [`Checkbox`].
    pub fn new(id: impl Into<ElementId>, checked: ToggleState) -> Self {
        Self {
            id: id.into(),
            toggle_state: checked,
            style: ToggleStyle::default(),
            disabled: false,
            placeholder: false,
            filled: false,
            visualization: false,
            label: None,
            label_size: LabelSize::Default,
            label_color: Color::Muted,
            tooltip: None,
            on_click: None,
        }
    }

    /// Sets the disabled state of the [`Checkbox`].
    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Binds a handler to the [`Checkbox`] that will be called when clicked.
    pub fn on_click(mut self, handler: impl Fn(&ToggleState, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(move |state, _, window, cx| handler(state, window, cx)));
        self
    }

    pub fn on_click_ext(
        mut self,
        handler: impl Fn(&ToggleState, &ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    /// Sets the `fill` setting of the checkbox, indicating whether it should be filled.
    pub const fn fill(mut self) -> Self {
        self.filled = true;
        self
    }

    /// Makes the checkbox look enabled but without pointer cursor and hover styles.
    /// Primarily used for uninteractive markdown previews.
    pub const fn visualization_only(mut self, visualization: bool) -> Self {
        self.visualization = visualization;
        self
    }

    /// Match the style of the checkbox to the current elevation using [`ToggleStyle::ElevationBased`].
    pub const fn elevation(mut self, elevation: ElevationIndex) -> Self {
        self.style = ToggleStyle::ElevationBased(elevation);
        self
    }

    /// Sets the tooltip for the checkbox.
    pub fn tooltip(mut self, tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self {
        self.tooltip = Some(Box::new(tooltip));
        self
    }

    fn bg_color(&self) -> Hsla {
        let style = self.style.clone();
        match (style, self.filled) {
            (ToggleStyle::Ghost, false) => theme::theme().colors().ghost_element_background,
            (ToggleStyle::Ghost, true) => theme::theme().colors().element_background,
            (ToggleStyle::ElevationBased(_), false) => gpui::transparent_black(),
            (ToggleStyle::ElevationBased(elevation), true) => elevation.darker_bg(),
        }
    }

    fn border_color(&self) -> Hsla {
        if self.disabled {
            return theme::theme().colors().border_variant;
        }

        match self.style.clone() {
            ToggleStyle::Ghost => theme::theme().colors().border,
            ToggleStyle::ElevationBased(_) => theme::theme().colors().border,
        }
    }

    pub const fn container_size() -> Pixels {
        px(20.0)
    }
}

impl RenderOnce for Checkbox {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let group_id = format!("checkbox_group_{:?}", self.id);
        let color = if self.disabled { Color::Disabled } else { Color::Selected };

        let icon = match self.toggle_state {
            ToggleState::Selected => {
                if self.placeholder {
                    None
                } else {
                    Some(Icon::new(icons::CHECK).size(IconSize::Small).color(color))
                }
            }
            ToggleState::Indeterminate => Some(Icon::new(icons::DASH).size(IconSize::Small).color(color)),
            ToggleState::Unselected => None,
        };

        let bg_color = self.bg_color();
        let border_color = self.border_color();
        let hover_border_color = border_color.alpha(0.7);

        let size = Self::container_size();

        let checkbox = h_flex().group(group_id.clone()).id(self.id.clone()).size(size).justify_center().child(
            div()
                .flex()
                .flex_none()
                .justify_center()
                .items_center()
                .m_1()
                .size_4()
                .rounded_xs()
                .bg(bg_color)
                .border_1()
                .border_color(border_color)
                .when(self.disabled, |this| this.cursor_not_allowed())
                .when(self.disabled, |this| this.bg(theme::theme().colors().element_disabled.opacity(0.6)))
                .when(!self.disabled && !self.visualization, |this| {
                    this.group_hover(group_id.clone(), |el| el.border_color(hover_border_color))
                })
                .when(self.placeholder, |this| {
                    this.child(div().flex_none().rounded_full().bg(color.color().alpha(0.5)).size(px(4.)))
                })
                .children(icon),
        );

        h_flex()
            .id(self.id)
            .map(|this| {
                if self.disabled {
                    this.cursor_not_allowed()
                } else if self.visualization {
                    this.cursor_default()
                } else {
                    this.cursor_pointer()
                }
            })
            .gap(DynamicSpacing::Base06.rems())
            .child(checkbox)
            .when_some(self.label, |this, label| {
                this.child(Label::new(label).color(self.label_color).size(self.label_size))
            })
            .when_some(self.tooltip, |this, tooltip| this.tooltip(move |window, cx| tooltip(window, cx)))
            .when_some(self.on_click.filter(|_| !self.disabled), |this, on_click| {
                this.on_click(move |click, window, cx| on_click(&self.toggle_state.inverse(), click, window, cx))
            })
    }
}

/// Defines the color for a switch component.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Clone, Copy, Default)]
enum SwitchColor {
    #[default]
    Accent,
}

impl From<SwitchColor> for Color {
    fn from(color: SwitchColor) -> Self {
        match color {
            SwitchColor::Accent => Color::Accent,
        }
    }
}
