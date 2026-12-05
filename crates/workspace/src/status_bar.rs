use gpui::AnyView;
use gpui::App;
use gpui::Context;
use gpui::Entity;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::Render;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::Window;
use gpui::px;
use ui::ButtonSize;
use ui::Color;
use ui::DynamicSpacing;
use ui::h_flex;

use crate::ItemHandle;
use crate::Pane;

pub trait StatusItemView: Render {
    /// Event callback that is triggered when the active pane item changes.
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
}

trait StatusItemViewHandle: Send {
    fn to_any(&self) -> AnyView;
    fn set_active_pane_item(&self, active_pane_item: Option<&dyn ItemHandle>, window: &mut Window, cx: &mut App);
}

/// Accent while the item is active or the modal open, so every such button reads the same way.
pub const fn status_item_color(active: bool) -> Color {
    if active { Color::Accent } else { Color::Default }
}

pub struct StatusBar {
    left_items: Vec<Box<dyn StatusItemViewHandle>>,
    right_items: Vec<Box<dyn StatusItemViewHandle>>,
    active_pane: Entity<Pane>,
    focus_handle: FocusHandle,
    observe_active_pane: Subscription,
}

impl Focusable for StatusBar {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for StatusBar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .id("status-bar")
            .track_focus(&self.focus_handle)
            .key_context("StatusBar")
            // A tab group so region navigation reaches the controls: Tab steps through them, arrows
            // move between them once inside.
            .tab_group()
            .on_key_down(cx.listener(|status_bar, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "right" => {
                        status_bar.move_item_focus(true, window, cx);
                        cx.stop_propagation();
                    }
                    "left" => {
                        status_bar.move_item_focus(false, window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .size_full()
            .justify_between()
            .gap(DynamicSpacing::Base08.rems())
            .px(ui::utils::CARD_GAP)
            .py(vertical_padding())
            .bg(theme::theme().colors().status_bar_background)
            .child(self.render_left_tools())
            .child(self.render_right_tools())
    }
}

/// The even gap above and below the items, matching the floating card gap.
fn vertical_padding() -> Pixels {
    ui::utils::CARD_GAP - px(2.)
}

/// The bar's height when its items are `item_height` tall.
fn bar_height(item_height: Pixels) -> Pixels {
    item_height + vertical_padding() * 2.
}

impl StatusBar {
    /// The bar is as tall as its items, which are all default-sized buttons.
    pub(crate) fn height(window: &Window) -> Pixels {
        bar_height(ButtonSize::Default.rems().to_pixels(window.rem_size()))
    }

    fn render_left_tools(&self) -> impl IntoElement {
        h_flex().gap_1().min_w_0().overflow_x_hidden().children(self.left_items.iter().map(|item| item.to_any()))
    }

    fn render_right_tools(&self) -> impl IntoElement {
        h_flex()
            .flex_shrink_0()
            .gap_1()
            .overflow_x_hidden()
            .children(self.right_items.iter().rev().map(|item| item.to_any()))
    }

    pub(crate) fn new(active_pane: &Entity<Pane>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let this = Self {
            left_items: Vec::default(),
            right_items: Vec::default(),
            active_pane: active_pane.clone(),
            focus_handle: cx.focus_handle(),
            observe_active_pane: cx
                .observe_in(active_pane, window, |this, _, window, cx| this.update_active_pane_item(window, cx)),
        };
        this.update_active_pane_item(window, cx);
        this
    }

    pub fn add_left_item<T>(&mut self, item: Entity<T>, window: &mut Window, cx: &mut Context<Self>)
    where
        T: 'static + StatusItemView,
    {
        let item = self.new_item(item, window, cx);
        self.left_items.push(item);
        cx.notify();
    }

    /// Wraps `item`, giving it the active pane item.
    fn new_item<T>(&self, item: Entity<T>, window: &mut Window, cx: &mut App) -> Box<dyn StatusItemViewHandle>
    where
        T: 'static + StatusItemView,
    {
        let active_pane_item = self.active_pane.read(cx).active_item();
        item.set_active_pane_item(active_pane_item.as_deref(), window, cx);
        Box::new(item)
    }

    pub fn item_of_type<T: StatusItemView>(&self) -> Option<Entity<T>> {
        self.left_items.iter().chain(&self.right_items).find_map(|item| item.to_any().downcast().ok())
    }

    pub fn add_right_item<T>(&mut self, item: Entity<T>, window: &mut Window, cx: &mut Context<Self>)
    where
        T: 'static + StatusItemView,
    {
        let item = self.new_item(item, window, cx);
        self.right_items.push(item);
        cx.notify();
    }

    pub(crate) fn set_active_pane(&mut self, active_pane: &Entity<Pane>, window: &mut Window, cx: &mut Context<Self>) {
        self.active_pane = active_pane.clone();
        self.observe_active_pane =
            cx.observe_in(active_pane, window, |this, _, window, cx| this.update_active_pane_item(window, cx));
        self.update_active_pane_item(window, cx);
    }

    fn update_active_pane_item(&self, window: &mut Window, cx: &mut Context<Self>) {
        let active_pane_item = self.active_pane.read(cx).active_item();
        for item in self.left_items.iter().chain(&self.right_items) {
            item.set_active_pane_item(active_pane_item.as_deref(), window, cx);
        }
    }

    /// Arrow keys are clamped to the status bar and stop at the ends; Tab leaves it.
    fn move_item_focus(&self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let previous = window.focused(cx);
        if forward {
            window.focus_next(cx);
        } else {
            window.focus_prev(cx);
        }
        let landed_in_status_bar = window.focused(cx).is_some_and(|handle| self.focus_handle.contains(&handle, window));
        if !landed_in_status_bar && let Some(previous) = previous {
            window.focus(&previous, cx);
        }
        cx.notify();
    }
}

impl<T: StatusItemView> StatusItemViewHandle for Entity<T> {
    fn to_any(&self) -> AnyView {
        self.clone().into()
    }

    fn set_active_pane_item(&self, active_pane_item: Option<&dyn ItemHandle>, window: &mut Window, cx: &mut App) {
        self.update(cx, |this, cx| this.set_active_pane_item(active_pane_item, window, cx));
    }
}

impl From<&dyn StatusItemViewHandle> for AnyView {
    fn from(val: &dyn StatusItemViewHandle) -> Self {
        val.to_any()
    }
}

#[cfg(test)]
mod tests {
    use ui::Color;

    use super::bar_height;
    use super::status_item_color;
    use super::vertical_padding;

    #[test]
    fn status_item_color_works() {
        assert_eq!(status_item_color(true), Color::Accent);
        assert_eq!(status_item_color(false), Color::Default);
    }

    #[test]
    fn bar_height_pads_items_evenly() {
        assert_eq!(bar_height(gpui::px(22.)), gpui::px(34.));
        assert_eq!(bar_height(gpui::px(0.)), vertical_padding() * 2.);
    }
}
