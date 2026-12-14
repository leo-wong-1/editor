use std::ops::Deref;
use std::ops::DerefMut;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use super::Stateful;
use super::StatefulInteractiveElement;
use crate::App;
use crate::Bounds;
use crate::DefiniteLength;
use crate::DevicePixels;
use crate::Element;
use crate::ElementId;
use crate::GlobalElementId;
use crate::Hitbox;
use crate::InteractiveElement;
use crate::Interactivity;
use crate::IntoElement;
use crate::LayoutId;
use crate::Length;
use crate::Pixels;
use crate::RenderImage;
use crate::Size;
use crate::StyleRefinement;
use crate::Styled;
use crate::Window;
use crate::point;
use crate::px;
use crate::size;

/// An image element.
pub struct Img {
    interactivity: Interactivity,
    image: Arc<RenderImage>,
}

/// Paints a decoded image; loading and decoding, and what to show meanwhile, belong to the caller.
pub fn img(image: Arc<RenderImage>) -> Img {
    Img { interactivity: Interactivity::default(), image }
}

impl Deref for Stateful<Img> {
    type Target = Img;

    fn deref(&self) -> &Self::Target {
        &self.element
    }
}

impl DerefMut for Stateful<Img> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.element
    }
}

/// The image state between frames.
struct ImgState {
    frame_index: usize,
    last_frame_time: Option<Instant>,
}

impl Element for Img {
    /// The animation frame to paint.
    type RequestLayoutState = usize;
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<ElementId> {
        self.interactivity.element_id.clone()
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        window.with_optional_element_state(global_id, |state, window| {
            let mut state = state.map(|state| state.unwrap_or(ImgState { frame_index: 0, last_frame_time: None }));

            let mut frame_index = state.as_ref().map_or(0, |state| state.frame_index);

            let layout_id = self.interactivity.request_layout(global_id, window, cx, |mut style, window, cx| {
                let data = &self.image;
                let frame_count = data.frame_count();
                let max_frame_index = frame_count.saturating_sub(1);

                if let Some(state) = &mut state {
                    state.frame_index = state.frame_index.min(max_frame_index);
                    if frame_count <= 1 || !window.is_window_active() {
                        state.last_frame_time = None;
                    } else if let Some(last_frame_time) = state.last_frame_time {
                        let current_time = Instant::now();
                        let elapsed = current_time - last_frame_time;
                        let frame_duration = Duration::from(data.delay(state.frame_index));

                        if elapsed >= frame_duration {
                            state.frame_index = (state.frame_index + 1) % frame_count;
                            state.last_frame_time = Some(
                                current_time
                                    .checked_sub(
                                        elapsed.checked_sub(frame_duration).expect("elapsed >= frame duration"),
                                    )
                                    .expect("overshoot is within elapsed time"),
                            );
                        }
                    } else {
                        state.last_frame_time = Some(Instant::now());
                    }
                    frame_index = state.frame_index;
                }

                let image_size = data.render_size(frame_index);

                if style.aspect_ratio.is_none() {
                    style.aspect_ratio = Some(image_size.width / image_size.height);
                }

                if style.size.width == Length::Auto {
                    style.size.width = match style.size.height {
                        Length::Definite(DefiniteLength::Absolute(abs_length)) => {
                            let height_px = abs_length.to_pixels(window.rem_size());
                            Length::Definite(px(image_size.width.0 * height_px.0 / image_size.height.0).into())
                        }
                        Length::Definite(..) | Length::Auto => Length::Definite(image_size.width.into()),
                    };
                }

                if style.size.height == Length::Auto {
                    style.size.height = match style.size.width {
                        Length::Definite(DefiniteLength::Absolute(abs_length)) => {
                            let width_px = abs_length.to_pixels(window.rem_size());
                            Length::Definite(px(image_size.height.0 * width_px.0 / image_size.width.0).into())
                        }
                        Length::Definite(..) | Length::Auto => Length::Definite(image_size.height.into()),
                    };
                }

                if global_id.is_some() && data.frame_count() > 1 && window.is_window_active() {
                    window.request_animation_frame();
                }

                window.request_layout(&style, None, cx)
            });

            ((layout_id, frame_index), state)
        })
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.interactivity.prepaint(global_id, bounds, bounds.size, window, cx, |_, _, hitbox, _, _| hitbox)
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        frame_index: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let frame_index = *frame_index;
        let data = Arc::clone(&self.image);
        self.interactivity.paint(global_id, bounds, hitbox.as_ref(), window, cx, |style, window, _cx| {
            if data.frame_count() == 0 {
                return;
            }
            let image_bounds = contain_bounds(bounds, data.size(frame_index));
            let corner_radii = style.corner_radii.to_pixels(window.rem_size());
            if let Err(error) = window.paint_image(image_bounds, corner_radii, &data, frame_index) {
                log::error!("{error:#}");
            }
        });
    }
}

impl Styled for Img {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.interactivity.base_style
    }
}

impl InteractiveElement for Img {
    fn interactivity(&mut self) -> &mut Interactivity {
        &mut self.interactivity
    }
}

impl IntoElement for Img {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl StatefulInteractiveElement for Img {}

/// Scales the image to fit within `bounds`, keeping its aspect ratio, centered.
fn contain_bounds(bounds: Bounds<Pixels>, image_size: Size<DevicePixels>) -> Bounds<Pixels> {
    let image_size = image_size.map(|dimension| Pixels::from(u32::from(dimension)));
    let image_ratio = image_size.width / image_size.height;
    let bounds_ratio = bounds.size.width / bounds.size.height;
    let new_size = if bounds_ratio > image_ratio {
        size(image_size.width * (bounds.size.height / image_size.height), bounds.size.height)
    } else {
        size(bounds.size.width, image_size.height * (bounds.size.width / image_size.width))
    };
    Bounds {
        origin: point(
            bounds.origin.x + (bounds.size.width - new_size.width) / 2.0,
            bounds.origin.y + (bounds.size.height - new_size.height) / 2.0,
        ),
        size: new_size,
    }
}

#[cfg(test)]
mod tests {
    use super::contain_bounds;
    use crate::Bounds;
    use crate::point;
    use crate::px;
    use crate::size;

    #[test]
    fn contain_bounds_letterboxes_and_centers() {
        let bounds = Bounds { origin: point(px(10.), px(20.)), size: size(px(100.), px(100.)) };
        let wide = contain_bounds(bounds, size(200.into(), 100.into()));
        assert_eq!(wide, Bounds { origin: point(px(10.), px(45.)), size: size(px(100.), px(50.)) });
        let tall = contain_bounds(bounds, size(50.into(), 100.into()));
        assert_eq!(tall, Bounds { origin: point(px(35.), px(20.)), size: size(px(50.), px(100.)) });
    }
}
