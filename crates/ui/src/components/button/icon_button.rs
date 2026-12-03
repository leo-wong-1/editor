use gpui::AnyView;
use gpui::App;
use gpui::DefiniteLength;
use gpui::ElementId;
use gpui::FluentBuilder as _;
use gpui::Hsla;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::RenderOnce;
use gpui::Window;
use gpui_shared_string::SharedString;
use icons::SvgIcon;

use super::button_like::ButtonCommon;
use super::button_like::ButtonLike;
use super::button_like::ButtonSize;
use super::button_like::ButtonStyle;
use crate::Color;
use crate::ElevationIndex;
use crate::Icon;
use crate::IconSize;
use crate::IconWithIndicator;
use crate::Indicator;
use crate::SelectableButton;
use crate::traits::clickable::Clickable;
use crate::traits::disableable::Disableable;
use crate::traits::fixed::FixedWidth;
use crate::traits::toggleable::Toggleable;
use crate::traits::visible_on_hover::VisibleOnHover;

/// The shape of an [`IconButton`].
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Clone, Copy)]
pub enum IconButtonShape {
    Square,
    Wide,
}

#[derive(IntoElement)]
pub struct IconButton {
    base: ButtonLike,
    shape: IconButtonShape,
    icon: SvgIcon,
    icon_size: IconSize,
    icon_color: Color,
    hover_color: Option<Color>,
    selected_icon: Option<SvgIcon>,
    selected_icon_color: Option<Color>,
    selected_style: Option<ButtonStyle>,
    indicator: Option<Indicator>,
    indicator_border_color: Option<Hsla>,
    alpha: Option<f32>,
}

impl IconButton {
    pub fn new(id: impl Into<ElementId>, icon: SvgIcon) -> Self {
        Self {
            base: ButtonLike::new(id),
            shape: IconButtonShape::Wide,
            icon,
            icon_size: IconSize::default(),
            icon_color: Color::Default,
            hover_color: None,
            selected_icon: None,
            selected_icon_color: None,
            selected_style: None,
            indicator: None,
            indicator_border_color: None,
            alpha: None,
        }
    }

    pub const fn shape(mut self, shape: IconButtonShape) -> Self {
        self.shape = shape;
        self
    }

    pub const fn icon_size(mut self, icon_size: IconSize) -> Self {
        self.icon_size = icon_size;
        self
    }

    pub const fn icon_color(mut self, icon_color: Color) -> Self {
        self.icon_color = icon_color;
        self
    }

    pub const fn alpha(mut self, alpha: f32) -> Self {
        self.alpha = Some(alpha);
        self
    }

    /// Overrides the height given by the button's size.
    pub fn height(mut self, height: DefiniteLength) -> Self {
        self.base = self.base.height(height);
        self
    }

    /// Sets the icon color used while the button is hovered.
    pub const fn hover_color(mut self, color: Color) -> Self {
        self.hover_color = Some(color);
        self
    }

    pub fn selected_icon(mut self, icon: impl Into<Option<SvgIcon>>) -> Self {
        self.selected_icon = icon.into();
        self
    }

    pub fn on_right_click(mut self, handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.base = self.base.on_right_click(handler);
        self
    }

    pub fn indicator(mut self, indicator: Indicator) -> Self {
        self.indicator = Some(indicator);
        self
    }

    pub const fn indicator_border_color(mut self, color: Option<Hsla>) -> Self {
        self.indicator_border_color = color;

        self
    }

    /// Use the given callback to construct a new tooltip view when the mouse hovers over this
    /// button. The tooltip itself is also hoverable and won't disappear when the user moves the
    /// mouse into the tooltip, allowing it to contain interactive elements like links or buttons.
    pub fn hoverable_tooltip(mut self, tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self {
        self.base = self.base.hoverable_tooltip(tooltip);
        self
    }
}

impl Disableable for IconButton {
    fn disabled(mut self, disabled: bool) -> Self {
        self.base = self.base.disabled(disabled);
        self
    }
}

impl Toggleable for IconButton {
    fn toggle_state(mut self, selected: bool) -> Self {
        self.base = self.base.toggle_state(selected);
        self
    }
}

impl SelectableButton for IconButton {
    fn selected_style(mut self, style: ButtonStyle) -> Self {
        self.selected_style = Some(style);
        self.base = self.base.selected_style(style);
        self
    }
}

impl Clickable for IconButton {
    #[inline(always)]
    fn on_click(mut self, handler: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.base = self.base.on_click(handler);
        self
    }

    fn cursor_style(mut self, cursor_style: gpui::CursorStyle) -> Self {
        self.base = self.base.cursor_style(cursor_style);
        self
    }
}

impl FixedWidth for IconButton {
    fn width(mut self, width: impl Into<DefiniteLength>) -> Self {
        self.base = self.base.width(width);
        self
    }

    fn full_width(mut self) -> Self {
        self.base = self.base.full_width();
        self
    }
}

impl ButtonCommon for IconButton {
    fn id(&self) -> &ElementId {
        self.base.id()
    }

    fn style(mut self, style: ButtonStyle) -> Self {
        self.base = self.base.style(style);
        self
    }

    fn size(mut self, size: ButtonSize) -> Self {
        self.base = self.base.size(size);
        self
    }

    #[inline(always)]
    fn tooltip(mut self, tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self {
        self.base = self.base.tooltip(tooltip);
        self
    }

    fn tab_index(mut self, tab_index: impl Into<isize>) -> Self {
        self.base = self.base.tab_index(tab_index);
        self
    }

    fn layer(mut self, elevation: ElevationIndex) -> Self {
        self.base = self.base.layer(elevation);
        self
    }

    fn track_focus(mut self, focus_handle: &gpui::FocusHandle) -> Self {
        self.base = self.base.track_focus(focus_handle);
        self
    }
}

impl VisibleOnHover for IconButton {
    fn visible_on_hover(mut self, group_name: impl Into<SharedString>) -> Self {
        self.base = self.base.visible_on_hover(group_name);
        self
    }
}

/// A selected icon button's icon colour: a tinted selected style's tint, else
/// the given colour or the accent. A neutral selected style (e.g. `Filled`)
/// has no colour of its own, so it must not reset the icon to the default.
fn selected_icon_color(selected_style: Option<ButtonStyle>, selected_icon_color: Option<Color>) -> Color {
    match selected_style {
        Some(ButtonStyle::Tinted(tint)) => tint.into(),
        _ => selected_icon_color.unwrap_or(Color::Selected),
    }
}

impl RenderOnce for IconButton {
    #[expect(refining_impl_trait)]
    fn render(self, window: &mut Window, cx: &mut App) -> ButtonLike {
        let is_disabled = self.base.disabled;
        let is_selected = self.base.selected;

        let icon = self.selected_icon.filter(|_| is_selected).unwrap_or(self.icon);

        let icon_color = if is_disabled {
            Color::Disabled
        } else if is_selected {
            selected_icon_color(self.selected_style, self.selected_icon_color)
        } else {
            let base_color = self.icon_color.color();
            Color::Custom(base_color.opacity(self.alpha.unwrap_or(1.0)))
        };

        let hover_color = self
            .hover_color
            .filter(|_| !is_disabled && !is_selected)
            .map(|color| Color::Custom(color.color().opacity(self.alpha.unwrap_or(1.0))));

        let icon_element = Icon::new(icon).size(self.icon_size).color(icon_color).group_hover_color(hover_color);

        self.base
            .map(|this| match self.shape {
                IconButtonShape::Square => {
                    let size = self.icon_size.square(window, cx);
                    this.width(size).height(size.into())
                }
                IconButtonShape::Wide => this,
            })
            .child(match self.indicator {
                Some(indicator) => IconWithIndicator::new(icon_element, Some(indicator))
                    .indicator_border_color(self.indicator_border_color)
                    .into_any_element(),
                None => icon_element.into_any_element(),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::selected_icon_color;
    use crate::ButtonStyle;
    use crate::Color;
    use crate::TintColor;

    #[test]
    fn selected_icon_color_works() {
        assert_eq!(selected_icon_color(None, None), Color::Selected);
        assert_eq!(selected_icon_color(None, Some(Color::Error)), Color::Error);
        assert_eq!(selected_icon_color(Some(ButtonStyle::Filled), None), Color::Selected);
        assert_eq!(selected_icon_color(Some(ButtonStyle::Tinted(TintColor::Warning)), None), Color::Warning);
    }
}
