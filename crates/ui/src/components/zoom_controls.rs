use actions::DecreaseBufferFontSize;
use actions::FitToView;
use actions::IncreaseBufferFontSize;
use actions::ResetBufferFontSize;
use gpui::Action;
use gpui::App;
use gpui::FocusHandle;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::RenderOnce;
use gpui::Styled as _;
use gpui::Window;

use crate::Button;
use crate::ButtonCommon as _;
use crate::Clickable as _;
use crate::Disableable as _;
use crate::FixedWidth as _;
use crate::IconButton;
use crate::LabelSize;
use crate::Tooltip;
use crate::h_flex;
use crate::styles::rems_from_px;

/// Scales the zoom buttons step through; the first and last are the limits.
const ZOOM_STEPS: [f32; 8] = [0.1, 0.25, 0.5, 1., 2., 4., 8., 16.];

/// The floating pill at a viewer's top right: zoom out, the percentage (click resets to 100%), zoom in, fit.
/// Buttons dispatch the global zoom actions and `FitToView` on `focus_handle`.
#[derive(IntoElement)]
pub struct ZoomControls {
    focus_handle: FocusHandle,
    scale: f32,
}

impl ZoomControls {
    pub const MIN_ZOOM: f32 = ZOOM_STEPS[0];
    pub const MAX_ZOOM: f32 = ZOOM_STEPS[ZOOM_STEPS.len() - 1];

    /// The next step above `scale`, or `None` at the limit.
    pub fn next_zoom_in(scale: f32) -> Option<f32> {
        ZOOM_STEPS.into_iter().find(|step| *step > scale)
    }

    /// The next step below `scale`, or `None` at the limit.
    pub fn next_zoom_out(scale: f32) -> Option<f32> {
        ZOOM_STEPS.into_iter().rev().find(|step| *step < scale)
    }

    /// `scale` is the viewer's current scale, 1 being 100%.
    pub const fn new(focus_handle: FocusHandle, scale: f32) -> Self {
        Self { focus_handle, scale }
    }
}

impl RenderOnce for ZoomControls {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let colors = theme::theme().colors();
        let focus_handle = &self.focus_handle;
        let dispatch = |action: &dyn Action| {
            let action = action.boxed_clone();
            let focus_handle = focus_handle.clone();
            move |_: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
                focus_handle.dispatch_action(action.as_ref(), window, cx);
            }
        };
        // Every button's hover fill is as tall as the percentage's and as round as the pill.
        let button_size = rems_from_px(24_f32);
        let icon_button = |id, icon, tooltip, action: &dyn Action, enabled: bool| {
            IconButton::new(id, icon)
                .rounded_full()
                .width(button_size)
                .height(button_size.into())
                .disabled(!enabled)
                .tooltip(Tooltip::for_action_title_in(tooltip, action, focus_handle))
                .on_click(dispatch(action))
        };
        let can_zoom_out = Self::next_zoom_out(self.scale).is_some();
        let can_zoom_in = Self::next_zoom_in(self.scale).is_some();

        h_flex()
            .absolute()
            .top_2()
            .right_2()
            .h_8()
            .px(rems_from_px(3_f32))
            .gap_0p5()
            .rounded_full()
            .border_1()
            .border_color(colors.border_disabled)
            .bg(colors.editor_background)
            .shadow_md()
            .occlude()
            .child(icon_button("zoom-out", icons::DASH, "Zoom Out", &DecreaseBufferFontSize, can_zoom_out))
            .child(
                Button::new("zoom-reset", percent_label(self.scale))
                    .rounded_full()
                    .height(button_size.into())
                    .label_size(LabelSize::Small)
                    .tooltip(Tooltip::for_action_title_in("Reset Zoom to 100%", &ResetBufferFontSize, focus_handle))
                    .on_click(dispatch(&ResetBufferFontSize)),
            )
            .child(icon_button("zoom-in", icons::PLUS, "Zoom In", &IncreaseBufferFontSize, can_zoom_in))
            .child(icon_button("zoom-fit", icons::FIT_TO_SCREEN, "Fit to View", &FitToView, true))
    }
}

fn percent_label(scale: f32) -> String {
    format!("{}%", (scale * 100.).round())
}

#[cfg(test)]
mod tests {
    use super::ZoomControls;
    use super::percent_label;

    #[test]
    fn label_is_the_scale_as_a_whole_percentage() {
        assert_eq!(percent_label(1.), "100%");
        assert_eq!(percent_label(0.376), "38%");
        assert_eq!(percent_label(16.), "1600%");
    }

    #[test]
    fn zoom_buttons_step_to_the_nearest_round_scale_and_stop_at_the_limits() {
        assert_eq!(ZoomControls::next_zoom_in(0.37), Some(0.5));
        assert_eq!(ZoomControls::next_zoom_in(1.), Some(2.));
        assert_eq!(ZoomControls::next_zoom_in(1.21), Some(2.));
        assert_eq!(ZoomControls::next_zoom_in(ZoomControls::MAX_ZOOM), None);
        assert_eq!(ZoomControls::next_zoom_out(0.37), Some(0.25));
        assert_eq!(ZoomControls::next_zoom_out(1.), Some(0.5));
        assert_eq!(ZoomControls::next_zoom_out(ZoomControls::MIN_ZOOM), None);
        assert_eq!(ZoomControls::next_zoom_out(0.05), None);
        assert_eq!((ZoomControls::MIN_ZOOM, ZoomControls::MAX_ZOOM), (0.1, 16.));
    }
}
