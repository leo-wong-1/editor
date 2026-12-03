use std::rc::Rc;

use gpui::AnyView;
use gpui::App;
use gpui::ClickEvent;
use gpui::DefiniteLength;
use gpui::FluentBuilder as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::RenderOnce;
use gpui::Styled as _;
use gpui::Window;
use gpui::div;
use gpui::relative;
use gpui_shared_string::SharedString;

use crate::ButtonCommon as _;
use crate::ButtonLike;
use crate::ButtonLikeRounding;
use crate::ButtonSize;
use crate::ButtonStyle;
use crate::Color;
use crate::Label;
use crate::LabelCommon as _;
use crate::LabelSize;
use crate::SelectableButton as _;
use crate::h_flex;
use crate::traits::clickable::Clickable as _;
use crate::traits::fixed::FixedWidth;
use crate::traits::toggleable::Toggleable as _;
use crate::v_flex;

/// The position of a [`ToggleButton`] within a group of buttons.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
struct ToggleButtonPosition {
    /// The toggle button is one of the leftmost of the group.
    leftmost: bool,
    /// The toggle button is one of the rightmost of the group.
    rightmost: bool,
    /// The toggle button is one of the topmost of the group.
    topmost: bool,
    /// The toggle button is one of the bottommost of the group.
    bottommost: bool,
}

impl ToggleButtonPosition {
    const fn to_rounding(self) -> ButtonLikeRounding {
        ButtonLikeRounding {
            top_left: self.topmost && self.leftmost,
            top_right: self.topmost && self.rightmost,
            bottom_right: self.bottommost && self.rightmost,
            bottom_left: self.bottommost && self.leftmost,
        }
    }
}

pub struct ButtonConfiguration {
    label: SharedString,
    #[allow(clippy::type_complexity)]
    on_click: Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    selected: bool,
    #[allow(clippy::type_complexity)]
    tooltip: Option<Rc<dyn Fn(&mut Window, &mut App) -> AnyView>>,
}

mod private {
    pub trait ToggleButtonStyle {}
}

pub trait ButtonBuilder: 'static + private::ToggleButtonStyle {
    fn into_configuration(self) -> ButtonConfiguration;
}

pub struct ToggleButtonSimple {
    label: SharedString,
    #[allow(clippy::type_complexity)]
    on_click: Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    selected: bool,
    #[allow(clippy::type_complexity)]
    tooltip: Option<Rc<dyn Fn(&mut Window, &mut App) -> AnyView>>,
}

impl ToggleButtonSimple {
    pub fn new(
        label: impl Into<SharedString>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self { label: label.into(), on_click: Box::new(on_click), selected: false, tooltip: None }
    }

    pub fn tooltip(mut self, tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self {
        self.tooltip = Some(Rc::new(tooltip));
        self
    }
}

impl private::ToggleButtonStyle for ToggleButtonSimple {}

impl ButtonBuilder for ToggleButtonSimple {
    fn into_configuration(self) -> ButtonConfiguration {
        ButtonConfiguration {
            label: self.label,
            on_click: self.on_click,
            selected: self.selected,
            tooltip: self.tooltip,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ToggleButtonGroupStyle {
    Transparent,
    Filled,
    Outlined,
}

#[derive(Clone, Copy, PartialEq)]
enum ToggleButtonGroupSize {
    Default,
    Medium,
    Large,
}

#[derive(IntoElement)]
pub struct ToggleButtonGroup<T, const COLS: usize = 3, const ROWS: usize = 1>
where
    T: ButtonBuilder,
{
    group_name: SharedString,
    rows: [[T; COLS]; ROWS],
    style: ToggleButtonGroupStyle,
    size: ToggleButtonGroupSize,
    label_size: LabelSize,
    group_width: Option<DefiniteLength>,
    auto_width: bool,
    selected_index: usize,
    tab_index: Option<isize>,
}

impl<T: ButtonBuilder, const COLS: usize> ToggleButtonGroup<T, COLS> {
    pub fn single_row(group_name: impl Into<SharedString>, buttons: [T; COLS]) -> Self {
        Self {
            group_name: group_name.into(),
            rows: [buttons],
            style: ToggleButtonGroupStyle::Transparent,
            size: ToggleButtonGroupSize::Default,
            label_size: LabelSize::Small,
            group_width: None,
            auto_width: false,
            selected_index: 0,
            tab_index: None,
        }
    }
}

impl<T: ButtonBuilder, const COLS: usize, const ROWS: usize> ToggleButtonGroup<T, COLS, ROWS> {
    pub const fn style(mut self, style: ToggleButtonGroupStyle) -> Self {
        self.style = style;
        self
    }

    pub const fn selected_index(mut self, index: usize) -> Self {
        self.selected_index = index;
        self
    }

    /// Makes the button group size itself to fit the content of the buttons,
    /// rather than filling the full width of its parent.
    pub const fn auto_width(mut self) -> Self {
        self.auto_width = true;
        self
    }

    pub const fn label_size(mut self, label_size: LabelSize) -> Self {
        self.label_size = label_size;
        self
    }

    const fn button_width() -> DefiniteLength {
        relative(1. / COLS as f32)
    }
}

impl<T: ButtonBuilder, const COLS: usize, const ROWS: usize> FixedWidth for ToggleButtonGroup<T, COLS, ROWS> {
    fn width(mut self, width: impl Into<DefiniteLength>) -> Self {
        self.group_width = Some(width.into());
        self
    }

    fn full_width(mut self) -> Self {
        self.group_width = Some(relative(1.));
        self
    }
}

impl<T: ButtonBuilder, const COLS: usize, const ROWS: usize> RenderOnce for ToggleButtonGroup<T, COLS, ROWS> {
    fn render(self, _window: &mut Window, _: &mut App) -> impl IntoElement {
        let entries = self.rows.into_iter().enumerate().map(|(row_index, row)| {
            let group_name = self.group_name.clone();
            row.into_iter().enumerate().map(move |(col_index, button)| {
                let ButtonConfiguration { label, on_click, selected, tooltip } = button.into_configuration();

                let entry_index = row_index * COLS + col_index;

                ButtonLike::new((group_name.clone(), entry_index))
                    .when(!self.auto_width, |this| this.full_width())
                    .rounding(Some(
                        ToggleButtonPosition {
                            leftmost: col_index == 0,
                            rightmost: col_index == COLS - 1,
                            topmost: row_index == 0,
                            bottommost: row_index == ROWS - 1,
                        }
                        .to_rounding(),
                    ))
                    .when_some(self.tab_index, |this, tab_index| this.tab_index(tab_index + entry_index.cast_signed()))
                    .when(entry_index == self.selected_index || selected, |this| {
                        this.toggle_state(true).selected_style(ButtonStyle::Filled)
                    })
                    .when(self.style == ToggleButtonGroupStyle::Filled, |button| button.style(ButtonStyle::Filled))
                    .when(self.size == ToggleButtonGroupSize::Medium, |button| button.size(ButtonSize::Medium))
                    .when(self.size == ToggleButtonGroupSize::Large, |button| button.size(ButtonSize::Large))
                    .child(
                        h_flex().w_full().px_2().gap_1p5().justify_center().flex_none().child(
                            Label::new(label)
                                .size(self.label_size)
                                .when(entry_index == self.selected_index || selected, |this| this.color(Color::Accent)),
                        ),
                    )
                    .when_some(tooltip, |this, tooltip| this.tooltip(move |window, cx| tooltip(window, cx)))
                    .on_click(on_click)
                    .into_any_element()
            })
        });

        let border_color = theme::theme().colors().border.opacity(0.6);
        let is_outlined_or_filled =
            self.style == ToggleButtonGroupStyle::Outlined || self.style == ToggleButtonGroupStyle::Filled;
        let is_transparent = self.style == ToggleButtonGroupStyle::Transparent;

        v_flex()
            .map(|this| {
                if let Some(width) = self.group_width {
                    this.w(width)
                } else if self.auto_width {
                    this
                } else {
                    this.w_full()
                }
            })
            .rounded_md()
            .overflow_hidden()
            .map(|this| if is_transparent { this.gap_px() } else { this.border_1().border_color(border_color) })
            .children(entries.enumerate().map(|(row_index, row)| {
                let last_row = row_index == ROWS - 1;
                h_flex()
                    .when(!is_outlined_or_filled, |this| this.gap_px())
                    .when(is_outlined_or_filled && !last_row, |this| this.border_b_1().border_color(border_color))
                    .children(row.enumerate().map(|(item_index, item)| {
                        let last_item = item_index == COLS - 1;
                        div()
                            .when(is_outlined_or_filled && !last_item, |this| {
                                this.border_r_1().border_color(border_color)
                            })
                            .when(!self.auto_width, |this| this.w(Self::button_width()))
                            .overflow_hidden()
                            .child(item)
                    }))
            }))
    }
}
