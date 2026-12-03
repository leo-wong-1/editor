use std::ops::Deref;
use std::ops::DerefMut;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use anyhow::Result;
use gpui_util::ResultExt as _;

use super::Stateful;
use super::StatefulInteractiveElement;
use crate::AnyElement;
use crate::AnyImageCache;
use crate::App;
use crate::Asset;
use crate::AssetLogger;
use crate::Bounds;
use crate::DefiniteLength;
use crate::DevicePixels;
use crate::Element;
use crate::ElementId;
use crate::GlobalElementId;
use crate::Hitbox;
use crate::Image;
use crate::ImageAssetLoader;
use crate::ImageCacheError;
use crate::InteractiveElement;
use crate::Interactivity;
use crate::IntoElement;
use crate::LayoutId;
use crate::Length;
use crate::Pixels;
use crate::RenderImage;
use crate::Resource;
use crate::Size;
use crate::StyleRefinement;
use crate::Styled;
use crate::Task;
use crate::Window;
use crate::point;
use crate::px;
use crate::size;

/// The delay before showing the loading state.
const LOADING_DELAY: Duration = Duration::from_millis(200);

/// A type alias to the resource loader that the `img()` element uses.
///
/// Note: that this is only for Resources, like URLs or file paths.
/// Custom loaders, or external images will not use this asset loader.
type ImgResourceLoader = AssetLogger<ImageAssetLoader>;

/// A source of image content.
#[derive(Clone)]
pub enum ImageSource {
    /// The image content will be loaded from some resource location.
    Resource(Resource),
    /// Cached image data.
    Render(Arc<RenderImage>),
    /// Cached image data.
    Image(Arc<Image>),
    /// A custom loading function to use.
    Custom(Arc<dyn Fn(&mut Window, &mut App) -> Option<Result<Arc<RenderImage>, ImageCacheError>>>),
}

impl From<&Path> for ImageSource {
    fn from(value: &Path) -> Self {
        Self::Resource(value.to_path_buf().into())
    }
}

impl From<Arc<Path>> for ImageSource {
    fn from(value: Arc<Path>) -> Self {
        Self::Resource(value.into())
    }
}

impl From<PathBuf> for ImageSource {
    fn from(value: PathBuf) -> Self {
        Self::Resource(value.into())
    }
}

impl From<Arc<RenderImage>> for ImageSource {
    fn from(value: Arc<RenderImage>) -> Self {
        Self::Render(value)
    }
}

impl From<Arc<Image>> for ImageSource {
    fn from(value: Arc<Image>) -> Self {
        Self::Image(value)
    }
}

impl<F> From<F> for ImageSource
where
    F: Fn(&mut Window, &mut App) -> Option<Result<Arc<RenderImage>, ImageCacheError>> + 'static,
{
    fn from(value: F) -> Self {
        Self::Custom(Arc::new(value))
    }
}

/// The style of an image element.
#[derive(Default)]
pub struct ImageStyle {
    grayscale: bool,
    loading: Option<Box<dyn Fn() -> AnyElement>>,
    fallback: Option<Box<dyn Fn() -> AnyElement>>,
}

/// Style an image element.
pub trait StyledImage: Sized {
    /// Get a mutable [ImageStyle] from the element.
    fn image_style(&mut self) -> &mut ImageStyle;

    /// Set a fallback function that will be invoked to render an error view should
    /// the image fail to load.
    fn with_fallback(mut self, fallback: impl Fn() -> AnyElement + 'static) -> Self {
        self.image_style().fallback = Some(Box::new(fallback));
        self
    }
}

impl StyledImage for Img {
    fn image_style(&mut self) -> &mut ImageStyle {
        &mut self.style
    }
}

impl StyledImage for Stateful<Img> {
    fn image_style(&mut self) -> &mut ImageStyle {
        &mut self.element.style
    }
}

/// An image element.
pub struct Img {
    interactivity: Interactivity,
    source: ImageSource,
    style: ImageStyle,
    image_cache: Option<AnyImageCache>,
}

/// Create a new image element.
pub fn img(source: impl Into<ImageSource>) -> Img {
    Img {
        interactivity: Interactivity::default(),
        source: source.into(),
        style: ImageStyle::default(),
        image_cache: None,
    }
}

impl Img {
    /// A list of all format extensions currently supported by this img element.
    pub const fn extensions() -> &'static [&'static str] {
        // The `image` crate is built with only these decoders enabled, plus `svg` via resvg
        &["jpg", "jpeg", "png", "gif", "webp", "svg"]
    }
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
    started_loading: Option<(Instant, Task<()>)>,
}

/// The image layout state between frames.
pub struct ImgLayoutState {
    frame_index: usize,
    replacement: Option<AnyElement>,
}

impl Element for Img {
    type RequestLayoutState = ImgLayoutState;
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
        let mut layout_state = ImgLayoutState { frame_index: 0, replacement: None };

        window.with_optional_element_state(global_id, |state, window| {
            let mut state = state.map(|state| {
                state.unwrap_or(ImgState { frame_index: 0, last_frame_time: None, started_loading: None })
            });

            let mut frame_index = state.as_ref().map_or(0, |state| state.frame_index);

            let layout_id = self.interactivity.request_layout(global_id, window, cx, |mut style, window, cx| {
                let mut replacement_id = None;

                match self.source.use_data(
                    self.image_cache.clone().or_else(|| window.image_cache_stack.last().cloned()),
                    window,
                    cx,
                ) {
                    Some(Ok(data)) => {
                        let frame_count = data.frame_count();
                        let max_frame_index = frame_count.saturating_sub(1);

                        if let Some(state) = &mut state {
                            state.frame_index = state.frame_index.min(max_frame_index);
                            if frame_count > 1 {
                                if window.is_window_active() {
                                    let current_time = Instant::now();
                                    if let Some(last_frame_time) = state.last_frame_time {
                                        let elapsed = current_time - last_frame_time;
                                        let frame_duration = Duration::from(data.delay(state.frame_index));

                                        if elapsed >= frame_duration {
                                            state.frame_index = (state.frame_index + 1) % frame_count;
                                            state.last_frame_time = Some(
                                                current_time
                                                    .checked_sub(
                                                        elapsed
                                                            .checked_sub(frame_duration)
                                                            .expect("elapsed >= frame duration"),
                                                    )
                                                    .expect("overshoot is within elapsed time"),
                                            );
                                        }
                                    } else {
                                        state.last_frame_time = Some(current_time);
                                    }
                                } else {
                                    state.last_frame_time = None;
                                }
                            } else {
                                state.last_frame_time = None;
                            }
                            state.started_loading = None;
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
                    }
                    Some(_err) => {
                        if let Some(fallback) = self.style.fallback.as_ref() {
                            let mut element = fallback();
                            replacement_id = Some(element.request_layout(window, cx));
                            layout_state.replacement = Some(element);
                        }
                        if let Some(state) = &mut state {
                            state.started_loading = None;
                        }
                    }
                    None => {
                        if let Some(state) = &mut state {
                            if let Some((started_loading, _)) = state.started_loading {
                                if started_loading.elapsed() > LOADING_DELAY
                                    && let Some(loading) = self.style.loading.as_ref()
                                {
                                    let mut element = loading();
                                    replacement_id = Some(element.request_layout(window, cx));
                                    layout_state.replacement = Some(element);
                                }
                            } else {
                                let current_view = window.current_view();
                                let task = window.spawn(cx, async move |cx| {
                                    cx.background_executor().timer(LOADING_DELAY).await;
                                    cx.update(move |_, cx| {
                                        cx.notify(current_view);
                                    })
                                    .ok();
                                });
                                state.started_loading = Some((Instant::now(), task));
                            }
                        }
                    }
                }

                window.request_layout(style, replacement_id, cx)
            });

            layout_state.frame_index = frame_index;

            ((layout_id, layout_state), state)
        })
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.interactivity.prepaint(global_id, bounds, bounds.size, window, cx, |_, _, hitbox, window, cx| {
            if let Some(replacement) = &mut request_layout.replacement {
                replacement.prepaint(window, cx);
            }

            hitbox
        })
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        layout_state: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let source = self.source.clone();
        self.interactivity.paint(global_id, bounds, hitbox.as_ref(), window, cx, |style, window, cx| {
            if let Some(Ok(data)) = source.use_data(
                self.image_cache.clone().or_else(|| window.image_cache_stack.last().cloned()),
                window,
                cx,
            ) {
                if data.frame_count() == 0 {
                    return;
                }
                let new_bounds = contain_bounds(bounds, data.size(layout_state.frame_index));
                let corner_radii = style.corner_radii.to_pixels(window.rem_size());
                window
                    .paint_image(bounds, new_bounds, corner_radii, data, layout_state.frame_index, self.style.grayscale)
                    .log_err();
            } else if let Some(replacement) = &mut layout_state.replacement {
                replacement.paint(window, cx);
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

impl ImageSource {
    pub(crate) fn use_data(
        &self,
        cache: Option<AnyImageCache>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        match self {
            ImageSource::Resource(resource) => {
                if let Some(cache) = cache {
                    cache.load(resource, window, cx)
                } else {
                    window.use_asset::<ImgResourceLoader>(resource, cx)
                }
            }
            ImageSource::Custom(loading_fn) => loading_fn(window, cx),
            ImageSource::Render(data) => Some(Ok(data.to_owned())),
            ImageSource::Image(data) => window.use_asset::<AssetLogger<ImageDecoder>>(data, cx),
        }
    }

    pub(crate) fn get_data(
        &self,
        cache: Option<AnyImageCache>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        match self {
            ImageSource::Resource(resource) => {
                if let Some(cache) = cache {
                    cache.load(resource, window, cx)
                } else {
                    window.get_asset::<ImgResourceLoader>(resource, cx)
                }
            }
            ImageSource::Custom(loading_fn) => loading_fn(window, cx),
            ImageSource::Render(data) => Some(Ok(data.to_owned())),
            ImageSource::Image(data) => window.get_asset::<AssetLogger<ImageDecoder>>(data, cx),
        }
    }

    /// Remove this image source from the asset system.
    pub(crate) fn remove_asset(&self, cx: &mut App) {
        match self {
            ImageSource::Resource(resource) => {
                cx.remove_asset::<ImgResourceLoader>(resource);
            }
            ImageSource::Custom(_) | ImageSource::Render(_) => {}
            ImageSource::Image(data) => cx.remove_asset::<AssetLogger<ImageDecoder>>(data),
        }
    }
}

#[derive(Clone)]
struct ImageDecoder(!);

impl Asset for ImageDecoder {
    type Source = Arc<Image>;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(source: Self::Source, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move { source.to_image_data(renderer).map_err(Into::into) }
    }
}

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
