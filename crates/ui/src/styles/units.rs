use gpui::Length;
use gpui::Rems;
use gpui::Window;
use gpui::rems;

/// The base size of a rem, in pixels.
pub const BASE_REM_SIZE_IN_PX: f32 = 16.;

/// Converts pixels to rems at the base rem size (16px), e.g. `rems_from_px(14_f32)`.
#[inline(always)]
pub fn rems_from_px(px: impl Into<f32>) -> Rems {
    rems(px.into() / BASE_REM_SIZE_IN_PX)
}

/// `percent` is a fraction of the viewport height, between `0.0` and `1.0`.
pub fn vh(percent: f32, window: &mut Window) -> Length {
    Length::from(window.viewport_size().height * percent)
}
