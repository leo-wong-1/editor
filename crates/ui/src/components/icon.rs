mod decorated_icon;
mod icon_decoration;

use std::time::Duration;

pub use decorated_icon::DecoratedIcon;
use gpui::AnimationElement;
use gpui::App;
use gpui::FluentBuilder as _;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::Pixels;
use gpui::Rems;
use gpui::RenderOnce;
use gpui::Styled as _;
use gpui::Transformation;
use gpui::Window;
use gpui::svg;
pub use icon_decoration::IconDecoration;
pub use icon_decoration::IconDecorationKind;
use icons::SvgIcon;

use crate::Color;
use crate::DynamicSpacing;
use crate::styles::rems_from_px;
use crate::traits::transformable::Transformable;

#[derive(IntoElement)]
pub enum AnyIcon {
    Icon(Icon),
    AnimatedIcon(AnimationElement<Icon>),
}

impl AnyIcon {
    /// Returns a new [`AnyIcon`] after applying the given mapping function
    /// to the contained [`Icon`].
    pub(crate) fn map(self, f: impl FnOnce(Icon) -> Icon) -> Self {
        match self {
            Self::Icon(icon) => Self::Icon(f(icon)),
            Self::AnimatedIcon(animated_icon) => Self::AnimatedIcon(animated_icon.map_element(f)),
        }
    }
}

impl From<Icon> for AnyIcon {
    fn from(value: Icon) -> Self {
        Self::Icon(value)
    }
}

impl From<AnimationElement<Icon>> for AnyIcon {
    fn from(value: AnimationElement<Icon>) -> Self {
        Self::AnimatedIcon(value)
    }
}

impl RenderOnce for AnyIcon {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        match self {
            Self::Icon(icon) => icon.into_any_element(),
            Self::AnimatedIcon(animated_icon) => animated_icon.into_any_element(),
        }
    }
}

#[derive(Default, PartialEq, Copy, Clone)]
pub enum IconSize {
    /// 10px.
    Indicator,
    /// 12px.
    XSmall,
    /// 14px.
    Small,
    #[default]
    /// 16px.
    Medium,
    /// 48px.
    XLarge,
    Custom(Rems),
}

impl IconSize {
    pub fn rems(self) -> Rems {
        match self {
            IconSize::Indicator => rems_from_px(10_f32),
            IconSize::XSmall => rems_from_px(12_f32),
            IconSize::Small => rems_from_px(14_f32),
            IconSize::Medium => rems_from_px(16_f32),
            IconSize::XLarge => rems_from_px(48_f32),
            IconSize::Custom(size) => size,
        }
    }

    /// Returns the individual components of the square that contains this [`IconSize`].
    ///
    /// The returned tuple contains:
    ///   1. The length of one side of the square
    ///   2. The padding of one side of the square
    fn square_components(self, window: &Window, cx: &App) -> (Pixels, Pixels) {
        let icon_size = self.rems() * window.rem_size();
        let padding = match self {
            IconSize::Indicator => DynamicSpacing::Base00.px(cx),
            IconSize::XSmall => DynamicSpacing::Base02.px(cx),
            IconSize::Small => DynamicSpacing::Base02.px(cx),
            IconSize::Medium => DynamicSpacing::Base02.px(cx),
            IconSize::XLarge => DynamicSpacing::Base02.px(cx),
            // TODO: Wire into dynamic spacing
            IconSize::Custom(size) => size.to_pixels(window.rem_size()),
        };

        (icon_size, padding)
    }

    /// Returns the length of a side of the square that contains this [`IconSize`], with padding.
    pub fn square(&self, window: &mut Window, cx: &mut App) -> Pixels {
        let (icon_size, padding) = self.square_components(window, cx);

        icon_size + padding * 2.
    }
}

impl From<SvgIcon> for Icon {
    fn from(icon: SvgIcon) -> Self {
        Icon::new(icon)
    }
}

#[derive(Clone, IntoElement)]
pub struct Icon {
    icon: SvgIcon,
    color: Color,
    group_hover_color: Option<Color>,
    size: Rems,
    transformation: Transformation,
    rotation_period: Option<Duration>,
}

impl Icon {
    pub fn new(icon: SvgIcon) -> Self {
        Self {
            icon,
            color: Color::default(),
            group_hover_color: None,
            size: IconSize::default().rems(),
            transformation: Transformation::default(),
            rotation_period: None,
        }
    }

    pub const fn color(mut self, color: Color) -> Self {
        self.color = color;
        self
    }

    pub fn size(mut self, size: IconSize) -> Self {
        self.size = size.rems();
        self
    }

    /// Sets the color used while the enclosing unnamed (`""`) group is hovered,
    /// such as the one set up by [`crate::ButtonLike`].
    ///
    /// Not to be exposed outside of the `ui` crate.
    pub(crate) fn group_hover_color(mut self, color: impl Into<Option<Color>>) -> Self {
        self.group_hover_color = color.into();
        self
    }

    /// Sets a custom size for the icon, in [`Rems`].
    ///
    /// Not to be exposed outside of the `ui` crate.
    pub(crate) const fn custom_size(mut self, size: Rems) -> Self {
        self.size = size;
        self
    }
}

impl Transformable for Icon {
    fn transform(mut self, transformation: Transformation) -> Self {
        self.transformation = transformation;
        self
    }

    fn animate_rotation(mut self, period: Duration) -> Self {
        self.rotation_period = Some(period);
        self
    }
}

impl RenderOnce for Icon {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let color = self.color.color();
        let svg = svg().embedded(self.icon.path(), self.icon.svg());
        let group_hover_color = self.group_hover_color.map(|color| color.color());

        svg.with_transformation(self.transformation)
            .when_some(self.rotation_period, |svg, period| svg.with_rotation_period(period))
            .size(self.size)
            .flex_none()
            .text_color(color)
            .when_some(group_hover_color, |this, hover_color| {
                this.group_hover("", |style| style.text_color(hover_color))
            })
            .into_any_element()
    }
}
