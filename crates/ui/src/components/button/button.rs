use gpui::AnyElement;
use gpui::AnyView;
use gpui::App;
use gpui::DefiniteLength;
use gpui::ElementId;
use gpui::FluentBuilder as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::RenderOnce;
use gpui::SharedString;
use gpui::Styled;
use gpui::Window;

use crate::ButtonCommon;
use crate::ButtonLike;
use crate::ButtonSize;
use crate::ButtonStyle;
use crate::Color;
use crate::DynamicSpacing;
use crate::ElevationIndex;
use crate::Icon;
use crate::IconSize;
use crate::KeyBinding;
use crate::KeybindingPosition;
use crate::Label;
use crate::LabelCommon;
use crate::LabelSize;
use crate::SelectableButton;
use crate::h_flex;
use crate::traits::animation_ext::CommonAnimationExt as _;
use crate::traits::clickable::Clickable;
use crate::traits::disableable::Disableable;
use crate::traits::fixed::FixedWidth;
use crate::traits::toggleable::Toggleable;

/// For icon-only buttons use [`IconButton`]; for anything custom, [`ButtonLike`].
#[derive(IntoElement)]
pub struct Button {
    base: ButtonLike,
    label: SharedString,
    label_color: Option<Color>,
    label_size: Option<LabelSize>,
    selected_label: Option<SharedString>,
    selected_label_color: Option<Color>,
    start_icon: Option<Icon>,
    start_slot: Option<AnyElement>,
    end_icon: Option<Icon>,
    key_binding: Option<KeyBinding>,
    key_binding_position: KeybindingPosition,
    alpha: Option<f32>,
    truncate: bool,
    loading: bool,
}

impl Button {
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            base: ButtonLike::new(id),
            label: label.into(),
            label_color: None,
            label_size: None,
            selected_label: None,
            selected_label_color: None,
            start_icon: None,
            start_slot: None,
            end_icon: None,
            key_binding: None,
            key_binding_position: KeybindingPosition::default(),
            alpha: None,
            truncate: false,
            loading: false,
        }
    }

    /// Rounds both ends of the button into a pill.
    pub fn rounded_full(mut self) -> Self {
        self.base = self.base.rounded_full();
        self
    }

    /// Overrides the height given by the button's size.
    pub fn height(mut self, height: DefiniteLength) -> Self {
        self.base = self.base.height(height);
        self
    }

    /// Sets the color of the button's label.
    pub fn color(mut self, label_color: impl Into<Option<Color>>) -> Self {
        self.label_color = label_color.into();
        self
    }

    /// Defines the size of the button's label.
    pub fn label_size(mut self, label_size: impl Into<Option<LabelSize>>) -> Self {
        self.label_size = label_size.into();
        self
    }

    /// The icon turns `Color::Disabled` when the button is disabled.
    pub fn start_icon(mut self, icon: impl Into<Option<Icon>>) -> Self {
        self.start_icon = icon.into();
        self
    }

    /// Placed after the start icon, for leading content an [`Icon`] cannot express (e.g. an icon
    /// with a status indicator). Hidden while loading.
    pub fn start_slot(mut self, slot: impl IntoElement) -> Self {
        self.start_slot = Some(slot.into_any_element());
        self
    }

    /// The icon turns `Color::Disabled` when the button is disabled.
    pub fn end_icon(mut self, icon: impl Into<Option<Icon>>) -> Self {
        self.end_icon = icon.into();
        self
    }

    /// Display the keybinding that triggers the button action.
    pub fn key_binding(mut self, key_binding: impl Into<Option<KeyBinding>>) -> Self {
        self.key_binding = key_binding.into();
        self
    }

    /// Sets the alpha property of the color of label.
    pub const fn alpha(mut self, alpha: f32) -> Self {
        self.alpha = Some(alpha);
        self
    }

    /// Only for dynamic labels that may overflow; static labels should never be truncated.
    pub const fn truncate(mut self, truncate: bool) -> Self {
        self.truncate = truncate;
        self
    }

    /// Shows a spinner in place of `start_icon`.
    pub const fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }
}

impl Toggleable for Button {
    /// Sets the selected state of the button.
    fn toggle_state(mut self, selected: bool) -> Self {
        self.base = self.base.toggle_state(selected);
        self
    }
}

impl SelectableButton for Button {
    /// Sets the style for the button in a selected state.
    fn selected_style(mut self, style: ButtonStyle) -> Self {
        self.base = self.base.selected_style(style);
        self
    }
}

impl Disableable for Button {
    /// The icon and label turn `Color::Disabled`.
    fn disabled(mut self, disabled: bool) -> Self {
        self.base = self.base.disabled(disabled);
        self
    }
}

impl Clickable for Button {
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

impl FixedWidth for Button {
    /// Sets a fixed width for the button.
    fn width(mut self, width: impl Into<DefiniteLength>) -> Self {
        self.base = self.base.width(width);
        self
    }

    /// Makes the button take up the full width of its container.
    fn full_width(mut self) -> Self {
        self.base = self.base.full_width();
        self
    }
}

impl ButtonCommon for Button {
    fn id(&self) -> &ElementId {
        self.base.id()
    }

    /// Sets the visual style of the button.
    fn style(mut self, style: ButtonStyle) -> Self {
        self.base = self.base.style(style);
        self
    }

    /// Sets the size of the button.
    fn size(mut self, size: ButtonSize) -> Self {
        self.base = self.base.size(size);
        self
    }

    /// Sets a tooltip that appears on hover.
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

impl RenderOnce for Button {
    #[expect(refining_impl_trait)]
    fn render(self, _window: &mut Window, _cx: &mut App) -> ButtonLike {
        let is_disabled = self.base.disabled;
        let is_selected = self.base.selected;

        let label = self.selected_label.filter(|_| is_selected).unwrap_or(self.label);

        let label_color = if is_disabled {
            Color::Disabled
        } else if is_selected {
            self.selected_label_color.unwrap_or(Color::Selected)
        } else {
            self.label_color.unwrap_or_default()
        };

        self.base.child(
            h_flex()
                .when(self.truncate, |this| this.min_w_0().overflow_hidden())
                .gap(DynamicSpacing::Base04.rems())
                .when_else(
                    self.loading,
                    |this| {
                        this.child(
                            Icon::new(icons::LOAD_CIRCLE)
                                .size(IconSize::Small)
                                .color(Color::Muted)
                                .with_rotate_animation(2),
                        )
                    },
                    |this| {
                        this.when_some(self.start_icon, |this, icon| {
                            this.child(if is_disabled { icon.color(Color::Disabled) } else { icon })
                        })
                        .children(self.start_slot)
                    },
                )
                .child(
                    h_flex()
                        .when(self.truncate, |this| this.min_w_0().overflow_hidden())
                        .when(self.key_binding_position == KeybindingPosition::Start, Styled::flex_row_reverse)
                        .gap(DynamicSpacing::Base06.rems())
                        .justify_between()
                        .child(
                            Label::new(label)
                                .color(label_color)
                                .size(self.label_size.unwrap_or_default())
                                .when_some(self.alpha, LabelCommon::alpha)
                                .when(self.truncate, LabelCommon::truncate),
                        )
                        .children(self.key_binding),
                )
                .when_some(self.end_icon, |this, icon| {
                    this.child(if is_disabled { icon.color(Color::Disabled) } else { icon })
                }),
        )
    }
}

#[cfg(test)]
mod tests {

    use super::Button;
    use super::Icon;

    #[test]
    fn start_slot_is_kept_alongside_start_icon() {
        let button = Button::new("button", "label");
        assert!(button.start_slot.is_none());

        let button = button.start_icon(Icon::new(icons::SERVER)).start_slot(gpui::div());
        assert!(button.start_icon.is_some());
        assert!(button.start_slot.is_some());
    }
}
