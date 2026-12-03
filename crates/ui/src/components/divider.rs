use gpui::App;
use gpui::Div;
use gpui::FluentBuilder as _;
use gpui::Hsla;
use gpui::IntoElement;
use gpui::RenderOnce;
use gpui::StyleRefinement;
use gpui::Styled;
use gpui::Window;
use gpui::div;
use refineable::Refineable as _;

#[derive(Clone, Copy, PartialEq)]
enum DividerDirection {
    Horizontal,
    Vertical,
}

/// The color of a [`Divider`].
#[derive(Default)]
pub enum DividerColor {
    Border,
    BorderFaded,
    #[default]
    BorderVariant,
}

impl DividerColor {
    fn hsla(self) -> Hsla {
        match self {
            DividerColor::Border => theme::theme().colors().border,
            DividerColor::BorderFaded => theme::theme().colors().border.opacity(0.6),
            DividerColor::BorderVariant => theme::theme().colors().border_variant,
        }
    }
}

#[derive(IntoElement)]
pub struct Divider {
    direction: DividerDirection,
    color: DividerColor,
    style: StyleRefinement,
    inset: bool,
}

impl Divider {
    pub fn horizontal() -> Self {
        Self {
            direction: DividerDirection::Horizontal,
            color: DividerColor::default(),
            style: StyleRefinement::default(),
            inset: false,
        }
    }

    pub fn vertical() -> Self {
        Self {
            direction: DividerDirection::Vertical,
            color: DividerColor::default(),
            style: StyleRefinement::default(),
            inset: false,
        }
    }

    pub const fn color(mut self, color: DividerColor) -> Self {
        self.color = color;
        self
    }

    fn render_solid(self, base: Div) -> impl IntoElement {
        base.bg(self.color.hsla())
    }
}

impl Styled for Divider {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Divider {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let mut base = match self.direction {
            DividerDirection::Horizontal => {
                div().min_w_0().h_px().max_h_px().w_full().when(self.inset, |this| this.mx_1p5())
            }
            DividerDirection::Vertical => div().min_w_0().w_px().h_4().when(self.inset, |this| this.my_1p5()),
        };

        base.style().refine(&self.style);

        self.render_solid(base)
    }
}
