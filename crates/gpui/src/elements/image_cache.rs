use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::io;
use std::mem;
use std::path::Path;
use std::sync::Arc;

use image::ImageError;
use image::ImageFormat;
use thiserror::Error;

use crate::App;
use crate::AppContext as _;
use crate::Asset;
use crate::AssetLogger;
use crate::Entity;
use crate::RenderImage;
use crate::Window;
use crate::asset_cache::CachedLoad;
use crate::decode_gif_image;
use crate::decode_static_image;
use crate::decode_webp_image;
use crate::hash;

/// Holds every image loaded through it, and drops them from all windows when released.
///
/// Elements are rebuilt each frame, so a view showing images from disk owns one of these
/// to keep the decoded images for as long as the view lives.
pub struct RetainAllImageCache(HashMap<u64, CachedLoad<Result<Arc<RenderImage>, ImageCacheError>>>);

impl fmt::Debug for RetainAllImageCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RetainAllImageCache").field("num_images", &self.0.len()).finish()
    }
}

impl RetainAllImageCache {
    /// Create a new image cache.
    #[inline]
    pub fn new(cx: &mut App) -> Entity<Self> {
        let e = cx.new(|_cx| RetainAllImageCache(HashMap::new()));
        cx.observe_release(&e, |image_cache, cx| {
            for (_, item) in mem::take(&mut image_cache.0) {
                if let Some(Ok(image)) = item.get() {
                    cx.drop_image(image, None);
                }
            }
        })
        .detach();
        e
    }

    /// Loads the image at `path`, returning `None` while it is loading.
    ///
    /// The view being rendered is redrawn once the load completes.
    pub fn load(
        &mut self,
        path: &Arc<Path>,
        window: &Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        self.0
            .entry(hash(path))
            .or_insert_with(|| CachedLoad::new(AssetLogger::<ImageAssetLoader>::load(Arc::clone(path), cx), cx))
            .use_by(window.current_view())
    }
}

/// An image loader for the GPUI asset system.
#[derive(Clone)]
struct ImageAssetLoader(!);

impl Asset for ImageAssetLoader {
    type Source = Arc<Path>;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(path: Self::Source, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        // TODO: Can we make SVGs always rescale?
        // let scale_factor = cx.scale_factor();
        let svg_renderer = cx.svg_renderer();
        async move {
            let bytes = fs::read(path.as_ref())?;

            if let Ok(format) = image::guess_format(&bytes) {
                let data = match format {
                    ImageFormat::Gif => decode_gif_image(&bytes)?,
                    ImageFormat::WebP => decode_webp_image(&bytes)?,
                    _ => decode_static_image(&bytes, format)?,
                };

                Ok(Arc::new(RenderImage::new(data)))
            } else {
                svg_renderer.render_single_frame(&bytes, 1.0).map_err(Into::into)
            }
        }
    }
}

/// An error that can occur when interacting with the image cache.
#[derive(Debug, Error, Clone)]
pub enum ImageCacheError {
    /// Some other kind of error occurred.
    #[error("error: {0}")]
    Other(#[from] Arc<anyhow::Error>),
    /// An error that occurred while reading the image from disk.
    #[error("IO error: {0}")]
    Io(Arc<io::Error>),
    /// An error that occurred while processing an image.
    #[error("image error: {0}")]
    Image(Arc<ImageError>),
    /// An error that occurred while processing an SVG.
    #[error("svg error: {0}")]
    Usvg(Arc<usvg::Error>),
}

impl From<anyhow::Error> for ImageCacheError {
    fn from(value: anyhow::Error) -> Self {
        Self::Other(Arc::new(value))
    }
}

impl From<io::Error> for ImageCacheError {
    fn from(value: io::Error) -> Self {
        Self::Io(Arc::new(value))
    }
}

impl From<usvg::Error> for ImageCacheError {
    fn from(value: usvg::Error) -> Self {
        Self::Usvg(Arc::new(value))
    }
}

impl From<ImageError> for ImageCacheError {
    fn from(value: ImageError) -> Self {
        Self::Image(Arc::new(value))
    }
}
