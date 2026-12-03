use gpui::App;
use gpui::FluentBuilder as _;
use gpui::Hsla;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::Point;
use gpui::RenderOnce;
use gpui::Styled as _;
use gpui::Window;
use gpui::div;
use gpui::px;
use gpui::svg;
use gpui_shared_string::SharedString;
use icons::SvgIcon;
use strum::EnumIter;
use strum::EnumString;

const ICON_DECORATION_SIZE: Pixels = px(11.);

#[derive(Debug, PartialEq, Eq, Copy, Clone, EnumIter, EnumString)]
pub enum IconDecorationKind {
    X,
    Dot,
    Triangle,
}

impl IconDecorationKind {
    const fn fg(self) -> SvgIcon {
        match self {
            Self::X => icons::knockout::X_FG,
            Self::Dot => icons::knockout::DOT_FG,
            Self::Triangle => icons::knockout::TRIANGLE_FG,
        }
    }

    /// The silhouette that knocks out the background so the icon reads as having a stroke.
    const fn bg(self) -> SvgIcon {
        match self {
            Self::X => icons::knockout::X_BG,
            Self::Dot => icons::knockout::DOT_BG,
            Self::Triangle => icons::knockout::TRIANGLE_BG,
        }
    }
}

/// The decoration for an icon.
///
/// For example, this can show an indicator, an "x", or a diagonal strikethrough
/// to indicate something is disabled.
#[derive(IntoElement)]
pub struct IconDecoration {
    kind: IconDecorationKind,
    color: Hsla,
    knockout_color: Hsla,
    knockout_hover_color: Hsla,
    size: Pixels,
    position: Point<Pixels>,
    group_name: Option<SharedString>,
}

impl IconDecoration {
    /// Creates a new [`IconDecoration`].
    pub fn new(kind: IconDecorationKind, knockout_color: Hsla) -> Self {
        let color = theme::theme().colors().icon;
        let position = Point::default();

        Self {
            kind,
            color,
            knockout_color,
            knockout_hover_color: knockout_color,
            size: ICON_DECORATION_SIZE,
            position,
            group_name: None,
        }
    }

    /// Sets the kind of decoration.
    pub const fn kind(mut self, kind: IconDecorationKind) -> Self {
        self.kind = kind;
        self
    }

    /// Sets the color of the decoration.
    pub const fn color(mut self, color: Hsla) -> Self {
        self.color = color;
        self
    }

    /// Sets the color of the decoration that is used on hover.
    pub const fn knockout_hover_color(mut self, color: Hsla) -> Self {
        self.knockout_hover_color = color;
        self
    }

    /// Sets the position of the decoration.
    pub const fn position(mut self, position: Point<Pixels>) -> Self {
        self.position = position;
        self
    }

    /// Sets the size of the decoration.
    pub const fn size(mut self, size: Pixels) -> Self {
        self.size = size;
        self
    }

    /// Sets the name of the group the decoration belongs to.
    pub fn group_name(mut self, name: Option<SharedString>) -> Self {
        self.group_name = name;
        self
    }
}

impl RenderOnce for IconDecoration {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let size = self.size;
        let (fg, bg) = (self.kind.fg(), self.kind.bg());

        let foreground =
            svg().absolute().bottom_0().right_0().size(size).embedded(fg.path(), fg.svg()).text_color(self.color);

        let background = svg()
            .absolute()
            .bottom_0()
            .right_0()
            .size(size)
            .embedded(bg.path(), bg.svg())
            .text_color(self.knockout_color)
            .map(|this| match self.group_name {
                Some(group_name) => this.group_hover(group_name, |style| style.text_color(self.knockout_hover_color)),
                None => this.hover(|style| style.text_color(self.knockout_hover_color)),
            });

        div()
            .size(size)
            .flex_none()
            .absolute()
            .bottom(self.position.y)
            .right(self.position.x)
            .child(background)
            .child(foreground)
    }
}
