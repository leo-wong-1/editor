use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::mem;
use std::path::Path;
use std::sync::Arc;

use exception::Exception;
use exception::exception;
use image::ImageFormat;

use crate::App;
use crate::AppContext as _;
use crate::Asset;
use crate::AssetLogger;
use crate::Entity;
use crate::RenderImage;
use crate::SvgRenderer;
use crate::Window;
use crate::asset_cache::CachedLoad;
use crate::decode_gif_image;
use crate::decode_static_image;
use crate::decode_webp_image;
use crate::hash;

/// Keeps decoded images for as long as the owning view lives (elements are rebuilt each frame), and drops them
/// from all windows when released.
pub struct RetainAllImageCache(HashMap<u64, CachedLoad<Result<Arc<RenderImage>, Arc<Exception>>>>);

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

    /// Returns `None` while loading; the rendering view is redrawn once the load completes.
    pub fn load(
        &mut self,
        path: &Arc<Path>,
        window: &Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, Arc<Exception>>> {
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
    type Output = Result<Arc<RenderImage>, Arc<Exception>>;

    fn load(path: Self::Source, cx: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        // TODO: Can we make SVGs always rescale?
        // let scale_factor = cx.scale_factor();
        let svg_renderer = cx.svg_renderer();
        async move { load_image(&path, &svg_renderer).map_err(Arc::new) }
    }
}

fn load_image(path: &Path, svg_renderer: &SvgRenderer) -> Result<Arc<RenderImage>, Exception> {
    let bytes =
        fs::read(path).map_err(|error| exception!(format!("could not read {}", path.display()), source = error))?;
    if let Ok(format) = image::guess_format(&bytes) {
        let data = match format {
            ImageFormat::Gif => decode_gif_image(&bytes)?,
            ImageFormat::WebP => decode_webp_image(&bytes)?,
            _ => decode_static_image(&bytes, format)?,
        };
        Ok(Arc::new(RenderImage::new(data)))
    } else {
        svg_renderer
            .render_single_frame(&bytes, 1.0)
            .map_err(|error| exception!(format!("could not render {}", path.display()), source = error))
    }
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::fs;
    use std::process;

    use super::load_image;
    use crate::SvgRenderer;

    #[test]
    fn load_image_reads_svg_and_reports_failures() {
        let dir = env::temp_dir().join(format!("gpui-image-cache-{}", process::id()));
        fs::create_dir_all(&dir).unwrap();
        let renderer = SvgRenderer::new();

        let svg = dir.join("a.svg");
        fs::write(&svg, r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="3"/>"#).unwrap();
        assert_eq!(load_image(&svg, &renderer).unwrap().frame_count(), 1);

        let missing = dir.join("missing.png");
        let Err(error) = load_image(&missing, &renderer) else { panic!("missing file loaded") };
        assert_eq!(error.message, format!("could not read {}", missing.display()));

        let garbage = dir.join("garbage");
        fs::write(&garbage, "not an image").unwrap();
        let Err(error) = load_image(&garbage, &renderer) else { panic!("garbage loaded") };
        assert_eq!(error.message, format!("could not render {}", garbage.display()));
        assert!(error.source.is_some());

        fs::remove_dir_all(dir).unwrap();
    }
}
