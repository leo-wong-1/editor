use gpui::AnyElement;
use gpui::AnyView;
use gpui::App;
use gpui::ClickEvent;
use gpui::CursorStyle;
use gpui::DefiniteLength;
use gpui::Div;
use gpui::ElementId;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Hsla;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::MouseButton;
use gpui::MouseClickEvent;
use gpui::MouseDownEvent;
use gpui::MouseUpEvent;
use gpui::ParentElement;
use gpui::Rems;
use gpui::RenderOnce;
use gpui::StatefulInteractiveElement as _;
use gpui::StyleRefinement;
use gpui::Styled as _;
use gpui::Window;
use gpui::div;
use gpui::relative;
use gpui::transparent_black;
use gpui_shared_string::SharedString;
use smallvec::SmallVec;

use crate::Color;
use crate::DynamicSpacing;
use crate::ElevationIndex;
use crate::styles::StyledTypography as _;
use crate::styles::rems_from_px;
use crate::traits::clickable::Clickable;
use crate::traits::disableable::Disableable;
use crate::traits::fixed::FixedWidth;
use crate::traits::styled_ext::StyledExt as _;
use crate::traits::toggleable::Toggleable;
use crate::traits::visible_on_hover::VisibleOnHover;

/// A trait for buttons that can be Selected. Enables setting the [`ButtonStyle`] of a button when it is selected.
pub trait SelectableButton: Toggleable {
    fn selected_style(self, style: ButtonStyle) -> Self;
}

/// A common set of traits all buttons must implement.
pub trait ButtonCommon: Clickable + Disableable {
    /// A unique element ID to identify the button.
    fn id(&self) -> &ElementId;

    /// The visual style of the button.
    ///
    /// Most commonly will be [`ButtonStyle::Subtle`], or [`ButtonStyle::Filled`]
    /// for an emphasized button.
    fn style(self, style: ButtonStyle) -> Self;

    /// The size of the button.
    ///
    /// Most buttons will use the default size.
    ///
    /// [`ButtonSize`] can also be used to help build non-button elements
    /// that are consistently sized with buttons.
    fn size(self, size: ButtonSize) -> Self;

    /// The tooltip that shows when a user hovers over the button.
    ///
    /// Nearly all interactable elements should have a tooltip. Some example
    /// exceptions might a scroll bar, or a slider.
    fn tooltip(self, tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self;

    fn tab_index(self, tab_index: impl Into<isize>) -> Self;

    fn layer(self, elevation: ElevationIndex) -> Self;

    fn track_focus(self, focus_handle: &FocusHandle) -> Self;
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Clone, Copy, Default)]
pub enum IconPosition {
    #[default]
    Start,
    End,
}

#[derive(Default, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Clone, Copy)]
pub(crate) enum KeybindingPosition {
    Start,
    #[default]
    End,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Clone, Copy, Default)]
pub enum TintColor {
    #[default]
    Accent,
    Error,
    Warning,
    Success,
}

impl TintColor {
    fn button_like_style(self) -> ButtonLikeStyles {
        match self {
            TintColor::Accent => ButtonLikeStyles {
                background: theme::theme().status().info_background,
                border_color: theme::theme().status().info_border,
                label_color: theme::theme().colors().text,
                icon_color: theme::theme().colors().text,
            },
            TintColor::Error => ButtonLikeStyles {
                background: theme::theme().status().error_background,
                border_color: theme::theme().status().error_border,
                label_color: theme::theme().colors().text,
                icon_color: theme::theme().colors().text,
            },
            TintColor::Warning => ButtonLikeStyles {
                background: theme::theme().status().warning_background,
                border_color: theme::theme().status().warning_border,
                label_color: theme::theme().colors().text,
                icon_color: theme::theme().colors().text,
            },
            TintColor::Success => ButtonLikeStyles {
                background: theme::theme().status().success_background,
                border_color: theme::theme().status().success_border,
                label_color: theme::theme().colors().text,
                icon_color: theme::theme().colors().text,
            },
        }
    }
}

impl From<TintColor> for Color {
    fn from(tint: TintColor) -> Self {
        match tint {
            TintColor::Accent => Color::Accent,
            TintColor::Error => Color::Error,
            TintColor::Warning => Color::Warning,
            TintColor::Success => Color::Success,
        }
    }
}

// Used to go from ButtonStyle -> Color through tint colors.
impl From<ButtonStyle> for Color {
    fn from(style: ButtonStyle) -> Self {
        match style {
            ButtonStyle::Tinted(tint) => tint.into(),
            // lint: expect(wildcard_match) only some variants matter here
            _ => Color::Default,
        }
    }
}

/// The visual appearance of a button.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Clone, Copy, Default)]
pub enum ButtonStyle {
    /// A filled button with a solid background color. Provides emphasis versus
    /// the more common subtle button.
    Filled,

    /// Used to emphasize a button in some way, like a selected state, or a semantic
    /// coloring like an error or success button.
    Tinted(TintColor),

    /// Usually used as a secondary action that should have more emphasis than
    /// a fully transparent button.
    Outlined,

    /// A more de-emphasized version of the outlined button.
    OutlinedGhost,

    /// Like [`ButtonStyle::Outlined`], but with a caller-provided border color.
    OutlinedCustom(Hsla),

    /// The default button style, used for most buttons. Has a transparent background,
    /// but has a background color to indicate states like hover and active.
    #[default]
    Subtle,

    /// Used for buttons that only change foreground color on hover and active states.
    ///
    /// TODO: Better docs for this.
    Transparent,
}

/// Rounding for a button that may have straight edges.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Clone, Copy)]
pub(crate) struct ButtonLikeRounding {
    /// Top-left corner rounding.
    pub(crate) top_left: bool,
    /// Top-right corner rounding.
    pub(crate) top_right: bool,
    /// Bottom-right corner rounding.
    pub(crate) bottom_right: bool,
    /// Bottom-left corner rounding.
    pub(crate) bottom_left: bool,
}

impl ButtonLikeRounding {
    const ALL: Self = Self { top_left: true, top_right: true, bottom_right: true, bottom_left: true };
    const LEFT: Self = Self { top_left: true, top_right: false, bottom_right: false, bottom_left: true };
    const RIGHT: Self = Self { top_left: false, top_right: true, bottom_right: true, bottom_left: false };
}

#[derive(Debug, Clone)]
pub(crate) struct ButtonLikeStyles {
    background: Hsla,
    border_color: Hsla,
    #[allow(unused)]
    label_color: Hsla,
    #[allow(unused)]
    icon_color: Hsla,
}

fn element_bg_from_elevation(elevation: Option<ElevationIndex>) -> Hsla {
    match elevation {
        Some(ElevationIndex::Background) => theme::theme().colors().element_background,
        Some(ElevationIndex::ElevatedSurface) => theme::theme().colors().elevated_surface_background,
        Some(ElevationIndex::Surface) => theme::theme().colors().surface_background,
        Some(ElevationIndex::ModalSurface) => theme::theme().colors().background,
        _ => theme::theme().colors().element_background,
    }
}

impl ButtonStyle {
    fn enabled(self, elevation: Option<ElevationIndex>) -> ButtonLikeStyles {
        match self {
            ButtonStyle::Filled => ButtonLikeStyles {
                background: element_bg_from_elevation(elevation),
                border_color: transparent_black(),
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::Tinted(tint) => tint.button_like_style(),
            ButtonStyle::Outlined => ButtonLikeStyles {
                background: element_bg_from_elevation(elevation),
                border_color: theme::theme().colors().border_variant,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::OutlinedGhost => ButtonLikeStyles {
                background: transparent_black(),
                border_color: theme::theme().colors().border_variant,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::OutlinedCustom(border_color) => ButtonLikeStyles {
                background: transparent_black(),
                border_color,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::Subtle => ButtonLikeStyles {
                background: theme::theme().colors().ghost_element_background,
                border_color: transparent_black(),
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::Transparent => ButtonLikeStyles {
                background: transparent_black(),
                border_color: transparent_black(),
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
        }
    }

    fn hovered(self, elevation: Option<ElevationIndex>) -> ButtonLikeStyles {
        match self {
            ButtonStyle::Filled => {
                let mut filled_background = element_bg_from_elevation(elevation);
                filled_background.fade_out(0.5);

                ButtonLikeStyles {
                    background: filled_background,
                    border_color: transparent_black(),
                    label_color: Color::Default.color(),
                    icon_color: Color::Default.color(),
                }
            }
            ButtonStyle::Tinted(tint) => {
                let mut styles = tint.button_like_style();
                let theme = theme::theme();
                styles.background = theme.darken(styles.background, 0.05, 0.2);
                styles
            }
            ButtonStyle::Outlined => ButtonLikeStyles {
                background: theme::theme().colors().ghost_element_hover,
                border_color: theme::theme().colors().border,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::OutlinedGhost => ButtonLikeStyles {
                background: theme::theme().colors().ghost_element_hover,
                border_color: theme::theme().colors().border,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::OutlinedCustom(border_color) => ButtonLikeStyles {
                background: theme::theme().colors().ghost_element_hover,
                border_color,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::Subtle => ButtonLikeStyles {
                background: theme::theme().colors().ghost_element_hover,
                border_color: transparent_black(),
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::Transparent => ButtonLikeStyles {
                background: transparent_black(),
                border_color: transparent_black(),
                // TODO: These are not great
                label_color: Color::Muted.color(),
                // TODO: These are not great
                icon_color: Color::Muted.color(),
            },
        }
    }

    fn active(self) -> ButtonLikeStyles {
        match self {
            ButtonStyle::Filled => ButtonLikeStyles {
                background: theme::theme().colors().element_active,
                border_color: transparent_black(),
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::Tinted(tint) => tint.button_like_style(),
            ButtonStyle::Subtle => ButtonLikeStyles {
                background: theme::theme().colors().ghost_element_active,
                border_color: transparent_black(),
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::Outlined => ButtonLikeStyles {
                background: theme::theme().colors().element_active,
                border_color: theme::theme().colors().border_variant,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::OutlinedGhost => ButtonLikeStyles {
                background: transparent_black(),
                border_color: theme::theme().colors().border_variant,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::OutlinedCustom(border_color) => ButtonLikeStyles {
                background: theme::theme().colors().element_active,
                border_color,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::Transparent => ButtonLikeStyles {
                background: transparent_black(),
                border_color: transparent_black(),
                // TODO: These are not great
                label_color: Color::Muted.color(),
                // TODO: These are not great
                icon_color: Color::Muted.color(),
            },
        }
    }

    #[allow(unused)]
    pub(crate) fn focused(self, window: &Window, cx: &App) -> ButtonLikeStyles {
        match self {
            ButtonStyle::Filled => ButtonLikeStyles {
                background: theme::theme().colors().element_background,
                border_color: theme::theme().colors().border_focused,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::Tinted(tint) => tint.button_like_style(),
            ButtonStyle::Subtle => ButtonLikeStyles {
                background: theme::theme().colors().ghost_element_background,
                border_color: theme::theme().colors().border_focused,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::Outlined => ButtonLikeStyles {
                background: theme::theme().colors().ghost_element_background,
                border_color: theme::theme().colors().border,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::OutlinedGhost => ButtonLikeStyles {
                background: transparent_black(),
                border_color: theme::theme().colors().border,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::OutlinedCustom(border_color) => ButtonLikeStyles {
                background: theme::theme().colors().ghost_element_background,
                border_color,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::Transparent => ButtonLikeStyles {
                background: transparent_black(),
                border_color: theme::theme().colors().border_focused,
                label_color: Color::Accent.color(),
                icon_color: Color::Accent.color(),
            },
        }
    }

    #[allow(unused)]
    pub(crate) fn disabled(self, elevation: Option<ElevationIndex>, window: &Window, cx: &App) -> ButtonLikeStyles {
        match self {
            ButtonStyle::Filled => ButtonLikeStyles {
                background: theme::theme().colors().element_disabled,
                border_color: theme::theme().colors().border_disabled,
                label_color: Color::Disabled.color(),
                icon_color: Color::Disabled.color(),
            },
            ButtonStyle::Tinted(tint) => tint.button_like_style(),
            ButtonStyle::Subtle => ButtonLikeStyles {
                background: theme::theme().colors().ghost_element_disabled,
                border_color: theme::theme().colors().border_disabled,
                label_color: Color::Disabled.color(),
                icon_color: Color::Disabled.color(),
            },
            ButtonStyle::Outlined => ButtonLikeStyles {
                background: theme::theme().colors().element_disabled,
                border_color: theme::theme().colors().border_disabled,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::OutlinedGhost => ButtonLikeStyles {
                background: transparent_black(),
                border_color: theme::theme().colors().border_disabled,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::OutlinedCustom(_) => ButtonLikeStyles {
                background: theme::theme().colors().element_disabled,
                border_color: theme::theme().colors().border_disabled,
                label_color: Color::Default.color(),
                icon_color: Color::Default.color(),
            },
            ButtonStyle::Transparent => ButtonLikeStyles {
                background: transparent_black(),
                border_color: transparent_black(),
                label_color: Color::Disabled.color(),
                icon_color: Color::Disabled.color(),
            },
        }
    }
}

/// The height of a button.
///
/// Can also be used to size non-button elements to align with [`Button`]s.
#[derive(Default, PartialEq, Eq, Clone, Copy)]
pub enum ButtonSize {
    Large,
    Medium,
    #[default]
    Default,
    Compact,
    None,
}

impl ButtonSize {
    pub fn rems(self) -> Rems {
        match self {
            ButtonSize::Large => rems_from_px(32_f32),
            ButtonSize::Medium => rems_from_px(28_f32),
            ButtonSize::Default => rems_from_px(22_f32),
            ButtonSize::Compact => rems_from_px(18_f32),
            ButtonSize::None => rems_from_px(16_f32),
        }
    }
}

/// A button-like element that can be used to create a custom button when
/// prebuilt buttons are not sufficient. Use this sparingly, as it is
/// unconstrained and may make the UI feel less consistent.
///
/// This is also used to build the prebuilt buttons.
#[derive(IntoElement)]
pub struct ButtonLike {
    base: Div,
    id: ElementId,
    style: ButtonStyle,
    pub(super) disabled: bool,
    pub(super) selected: bool,
    selected_style: Option<ButtonStyle>,
    hover_background: Option<Hsla>,
    active_background: Option<Hsla>,
    width: Option<DefiniteLength>,
    height: Option<DefiniteLength>,
    layer: Option<ElevationIndex>,
    tab_index: Option<isize>,
    size: ButtonSize,
    rounding: Option<ButtonLikeRounding>,
    #[allow(clippy::type_complexity)]
    tooltip: Option<Box<dyn Fn(&mut Window, &mut App) -> AnyView>>,
    #[allow(clippy::type_complexity)]
    hoverable_tooltip: Option<Box<dyn Fn(&mut Window, &mut App) -> AnyView>>,
    cursor_style: CursorStyle,
    #[allow(clippy::type_complexity)]
    on_click: Option<Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>>,
    #[allow(clippy::type_complexity)]
    on_right_click: Option<Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>>,
    children: SmallVec<[AnyElement; 2]>,
    focus_handle: Option<FocusHandle>,
}

impl ButtonLike {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            base: div(),
            id: id.into(),
            style: ButtonStyle::default(),
            disabled: false,
            selected: false,
            selected_style: None,
            hover_background: None,
            active_background: None,
            width: None,
            height: None,
            size: ButtonSize::Default,
            rounding: Some(ButtonLikeRounding::ALL),
            tooltip: None,
            hoverable_tooltip: None,
            children: SmallVec::new(),
            cursor_style: CursorStyle::PointingHand,
            on_click: None,
            on_right_click: None,
            layer: None,
            tab_index: None,
            focus_handle: None,
        }
    }

    pub fn new_rounded_left(id: impl Into<ElementId>) -> Self {
        Self::new(id).rounding(ButtonLikeRounding::LEFT)
    }

    pub fn new_rounded_right(id: impl Into<ElementId>) -> Self {
        Self::new(id).rounding(ButtonLikeRounding::RIGHT)
    }

    pub fn opacity(mut self, opacity: f32) -> Self {
        self.base = self.base.opacity(opacity);
        self
    }

    pub const fn height(mut self, height: DefiniteLength) -> Self {
        self.height = Some(height);
        self
    }

    pub(super) fn rounded_full(mut self) -> Self {
        self.base = self.base.rounded_full();
        self.rounding(None)
    }

    /// The left half of a pill split in two buttons.
    pub fn pill_left(mut self) -> Self {
        self.base = self.base.rounded_l_full();
        self.rounding(None)
    }

    /// The right half of a pill split in two buttons.
    pub fn pill_right(mut self) -> Self {
        self.base = self.base.rounded_r_full();
        self.rounding(None)
    }

    pub(crate) fn rounding(mut self, rounding: impl Into<Option<ButtonLikeRounding>>) -> Self {
        self.rounding = rounding.into();
        self
    }

    pub(crate) fn on_right_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_right_click = Some(Box::new(handler));
        self
    }

    pub(crate) fn hoverable_tooltip(mut self, tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self {
        self.hoverable_tooltip = Some(Box::new(tooltip));
        self
    }
}

impl Disableable for ButtonLike {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl Toggleable for ButtonLike {
    fn toggle_state(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }
}

impl SelectableButton for ButtonLike {
    fn selected_style(mut self, style: ButtonStyle) -> Self {
        self.selected_style = Some(style);
        self
    }
}

impl Clickable for ButtonLike {
    #[inline(always)]
    fn on_click(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }

    fn cursor_style(mut self, cursor_style: CursorStyle) -> Self {
        self.cursor_style = cursor_style;
        self
    }
}

impl FixedWidth for ButtonLike {
    fn width(mut self, width: impl Into<DefiniteLength>) -> Self {
        self.width = Some(width.into());
        self
    }

    fn full_width(mut self) -> Self {
        self.width = Some(relative(1.));
        self
    }
}

impl ButtonCommon for ButtonLike {
    fn id(&self) -> &ElementId {
        &self.id
    }

    fn style(mut self, style: ButtonStyle) -> Self {
        self.style = style;
        self
    }

    fn size(mut self, size: ButtonSize) -> Self {
        self.size = size;
        self
    }

    #[inline(always)]
    fn tooltip(mut self, tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self {
        self.tooltip = Some(Box::new(tooltip));
        self
    }

    fn tab_index(mut self, tab_index: impl Into<isize>) -> Self {
        self.tab_index = Some(tab_index.into());
        self
    }

    fn layer(mut self, elevation: ElevationIndex) -> Self {
        self.layer = Some(elevation);
        self
    }

    fn track_focus(mut self, focus_handle: &FocusHandle) -> Self {
        self.focus_handle = Some(focus_handle.clone());
        self
    }
}

impl VisibleOnHover for ButtonLike {
    fn visible_on_hover(mut self, group_name: impl Into<SharedString>) -> Self {
        self.base = self.base.visible_on_hover(group_name);
        self
    }
}

impl ParentElement for ButtonLike {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for ButtonLike {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let style = self.selected_style.filter(|_| self.selected).unwrap_or(self.style);

        let is_outlined =
            matches!(self.style, ButtonStyle::Outlined | ButtonStyle::OutlinedGhost | ButtonStyle::OutlinedCustom(_));

        let active_background = self.active_background.unwrap_or_else(|| style.active().background);

        self.base
            .h_flex()
            .id(self.id.clone())
            .when_some(self.tab_index, |this, tab_index| {
                // Keep an already-focused button registered so disabling it does not
                // move focus outside the view.
                this.tab_index(tab_index).tab_stop(!self.disabled)
            })
            .when_some(self.focus_handle, |this, focus_handle| this.track_focus(&focus_handle))
            .font_ui()
            .group("")
            .flex_none()
            .h(self.height.unwrap_or_else(|| self.size.rems().into()))
            .when_some(self.width, |this, width| this.w(width).justify_center().text_center())
            .when(is_outlined, |this| this.border_1())
            .when_some(self.rounding, |this, rounding| {
                this.when(rounding.top_left, |this| this.rounded_tl_sm())
                    .when(rounding.top_right, |this| this.rounded_tr_sm())
                    .when(rounding.bottom_right, |this| this.rounded_br_sm())
                    .when(rounding.bottom_left, |this| this.rounded_bl_sm())
            })
            .gap(DynamicSpacing::Base04.rems())
            .map(|this| match self.size {
                ButtonSize::Large | ButtonSize::Medium => this.px(DynamicSpacing::Base08.rems()),
                ButtonSize::Default | ButtonSize::Compact => this.px(DynamicSpacing::Base04.rems()),
                ButtonSize::None => this.px_px(),
            })
            .border_color(style.enabled(self.layer).border_color)
            .bg(style.enabled(self.layer).background)
            .when(self.disabled, |this| {
                if self.cursor_style == CursorStyle::PointingHand {
                    this.cursor_not_allowed()
                } else {
                    this.cursor(self.cursor_style)
                }
            })
            .when(!self.disabled, |this| {
                // A button showing its selected style keeps that fill on hover: a
                // second, brighter fill on top of it is one state too many.
                let shows_selected_style = self.selected && self.selected_style.is_some();
                let hover_background = self.hover_background.unwrap_or_else(|| {
                    if shows_selected_style {
                        style.enabled(self.layer).background
                    } else {
                        style.hovered(self.layer).background
                    }
                });
                let focus_color = |refinement: StyleRefinement| refinement.bg(hover_background);

                this.cursor(self.cursor_style)
                    .hover(focus_color)
                    .map(|this| {
                        if is_outlined {
                            this.focus_visible(|s| s.border_color(theme::theme().colors().border_focused))
                        } else {
                            this.focus_visible(focus_color)
                        }
                    })
                    .active(|active| active.bg(active_background))
            })
            .when_some(self.on_right_click.filter(|_| !self.disabled), |this, on_right_click| {
                this.on_mouse_down(MouseButton::Right, |_event, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_mouse_up(MouseButton::Right, move |event, window, cx| {
                    cx.stop_propagation();
                    let click_event = ClickEvent::Mouse(MouseClickEvent {
                        down: MouseDownEvent {
                            button: MouseButton::Right,
                            position: event.position,
                            modifiers: event.modifiers,
                            click_count: 1,
                            first_mouse: false,
                        },
                        up: MouseUpEvent {
                            button: MouseButton::Right,
                            position: event.position,
                            modifiers: event.modifiers,
                            click_count: 1,
                        },
                    });
                    (on_right_click)(&click_event, window, cx);
                })
            })
            .when_some(self.on_click.filter(|_| !self.disabled), |this, on_click| {
                this.on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default()).on_click(
                    move |event, window, cx| {
                        cx.stop_propagation();
                        (on_click)(event, window, cx);
                    },
                )
            })
            .when_some(self.tooltip, |this, tooltip| this.tooltip(move |window, cx| tooltip(window, cx)))
            .when_some(self.hoverable_tooltip, |this, tooltip| {
                this.hoverable_tooltip(move |window, cx| tooltip(window, cx))
            })
            .children(self.children)
    }
}

#[cfg(test)]
mod tests {
    use gpui::Styled as _;
    use gpui::div;

    use super::ButtonLike;
    use super::ButtonLikeRounding;

    #[test]
    fn pill_uses_full_radius_instead_of_the_default_corner_override() {
        let button = ButtonLike::new("background");
        assert_eq!(button.rounding, Some(ButtonLikeRounding::ALL));

        let mut pill = button.rounded_full();
        assert!(pill.rounding.is_none());
        assert_eq!(pill.base.style().corner_radii, div().rounded_full().style().corner_radii);
    }

    #[test]
    fn pill_halves_round_their_own_side_only() {
        let mut left = ButtonLike::new("left").pill_left();
        assert!(left.rounding.is_none());
        assert_eq!(left.base.style().corner_radii, div().rounded_l_full().style().corner_radii);

        let mut right = ButtonLike::new("right").pill_right();
        assert!(right.rounding.is_none());
        assert_eq!(right.base.style().corner_radii, div().rounded_r_full().style().corner_radii);
    }
}
