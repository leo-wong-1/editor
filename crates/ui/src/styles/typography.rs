use gpui::App;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Rems;
use gpui::RenderOnce;
use gpui::SharedString;
use gpui::Styled;
use gpui::Window;
use gpui::div;
use gpui::rems;

use crate::font;
use crate::rems_from_px;

/// Extends [`gpui::Styled`] with typography-related styling methods.
pub trait StyledTypography: Styled + Sized {
    /// Sets the font family to the buffer font.
    fn font_buffer(self) -> Self {
        self.font_family(font::buffer_font().family.clone())
    }

    /// Sets the font family to the UI font.
    fn font_ui(self) -> Self {
        self.font_family(font::ui_font().family.clone())
    }

    /// `1rem` (16px at default scale), scaled by the user's `ui_scale`.
    fn text_ui_lg(self, cx: &App) -> Self {
        self.text_size(TextSize::Large.rems(cx))
    }

    /// `0.825rem` (14px at default scale), scaled by the user's `ui_scale`.
    fn text_ui(self, cx: &App) -> Self {
        self.text_size(TextSize::default().rems(cx))
    }

    /// `0.75rem` (12px at default scale), scaled by the user's `ui_scale`.
    fn text_ui_sm(self, cx: &App) -> Self {
        self.text_size(TextSize::Small.rems(cx))
    }

    /// `0.625rem` (10px at default scale), scaled by the user's `ui_scale`.
    fn text_ui_xs(self, cx: &App) -> Self {
        self.text_size(TextSize::XSmall.rems(cx))
    }
}

impl<E: Styled> StyledTypography for E {}

/// A utility for getting the size of various semantic text sizes.
#[derive(Debug, Default, Clone)]
pub enum TextSize {
    /// `0.825rem` (14px at default scale), scaled by the user's `ui_scale`.
    #[default]
    Default,
    /// `1rem` (16px at default scale), scaled by the user's `ui_scale`.
    Large,

    /// `0.75rem` (12px at default scale), scaled by the user's `ui_scale`.
    Small,

    /// `0.625rem` (10px at default scale), scaled by the user's `ui_scale`.
    XSmall,

    /// The UI font size, including zoom.
    Ui,
    /// The buffer font size, including zoom.
    Editor,
}

impl TextSize {
    /// Returns the text size in rems.
    pub fn rems(self, cx: &App) -> Rems {
        match self {
            Self::Large => rems_from_px(16_f32),
            Self::Default => rems_from_px(14_f32),
            Self::Small => rems_from_px(12_f32),
            Self::XSmall => rems_from_px(10_f32),
            Self::Ui => rems_from_px(font::ui_font_size(cx)),
            Self::Editor => rems_from_px(font::buffer_font_size(cx)),
        }
    }
}

/// Defaults to a Major Second scale.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Clone, Copy, Default)]
pub enum HeadlineSize {
    /// An extra small headline - `~14px` @16px/rem.
    XSmall,
    /// A small headline - `16px` @16px/rem.
    Small,
    #[default]
    /// A medium headline - `~18px` @16px/rem.
    Medium,
    /// A large headline - `~20px` @16px/rem.
    Large,
    /// An extra large headline - `~22px` @16px/rem.
    XLarge,
}

impl HeadlineSize {
    /// Returns the headline size in rems.
    const fn rems(self) -> Rems {
        match self {
            Self::XSmall => rems(0.88),
            Self::Small => rems(1.0),
            Self::Medium => rems(1.125),
            Self::Large => rems(1.27),
            Self::XLarge => rems(1.43),
        }
    }

    /// Returns the line height for the headline size.
    const fn line_height(self) -> Rems {
        match self {
            Self::XSmall | Self::Small | Self::Medium | Self::Large | Self::XLarge => rems(1.6),
        }
    }
}

/// A headline element, used to emphasize some text and
/// create a visual hierarchy.
#[derive(IntoElement)]
pub struct Headline {
    size: HeadlineSize,
    text: SharedString,
}

impl RenderOnce for Headline {
    fn render(self, _window: &mut Window, _: &mut App) -> impl IntoElement {
        let ui_font = font::ui_font().clone();

        div()
            .font(ui_font)
            .line_height(self.size.line_height())
            .text_size(self.size.rems())
            .text_color(theme::theme().colors().text)
            .child(self.text)
    }
}

impl Headline {
    /// Create a new headline element.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self { size: HeadlineSize::default(), text: text.into() }
    }

    /// Set the size of the headline.
    pub const fn size(mut self, size: HeadlineSize) -> Self {
        self.size = size;
        self
    }
}
