use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;

use exception::Exception;
use exception::exception;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::ParsedSvg;
use gpui::SvgRenderer;
use gpui::Task;
use image::ExtendedColorType;
use image::ImageDecoder as _;
use image::ImageFormat as RasterImageFormat;
use image::ImageReader;
use language::DiskState;
use language::File as _;
use language::LocalFile as _;
use project::Project;
use project::ProjectItem;
use project::ProjectPath;
use worktree::LoadedBinaryFile;
use worktree::ProjectEntryId;
use worktree::Worktree;

#[derive(Debug)]
pub(crate) enum ImageItemEvent {
    Reloaded,
    FileHandleChanged,
}

impl EventEmitter<ImageItemEvent> for ImageItem {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImageFormat {
    Raster(RasterImageFormat),
    Svg,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ImageMetadata {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) file_size: u64,
    pub(crate) colors: Option<ImageColorInfo>,
    pub(crate) format: ImageFormat,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ImageColorInfo {
    pub(crate) channels: u8,
    bits_per_channel: u8,
}

impl ImageColorInfo {
    #[expect(clippy::match_same_arms, reason = "lookup table")]
    fn from_color_type(color_type: impl Into<ExtendedColorType>) -> Option<Self> {
        let (channels, bits_per_channel) = match color_type.into() {
            ExtendedColorType::L8 => (1, 8),
            ExtendedColorType::L16 => (1, 16),
            ExtendedColorType::La8 => (2, 8),
            ExtendedColorType::La16 => (2, 16),
            ExtendedColorType::Rgb8 => (3, 8),
            ExtendedColorType::Rgb16 => (3, 16),
            ExtendedColorType::Rgba8 => (4, 8),
            ExtendedColorType::Rgba16 => (4, 16),
            ExtendedColorType::A8 => (1, 8),
            ExtendedColorType::Bgr8 => (3, 8),
            ExtendedColorType::Bgra8 => (4, 8),
            ExtendedColorType::Cmyk8 => (4, 8),
            _ => return None,
        };

        Some(Self { channels, bits_per_channel })
    }

    pub(crate) const fn bits_per_pixel(self) -> u8 {
        self.channels * self.bits_per_channel
    }
}

pub(crate) enum ImageSource {
    /// Parsed once per file revision; the viewer rasterizes it again as the zoom grows.
    Svg(Box<ParsedSvg>),
    Raster {
        bytes: Vec<u8>,
        format: RasterImageFormat,
    },
}

/// One revision of the file: what to decode and what its headers say, read from the same bytes.
pub(crate) struct LoadedImage {
    pub(crate) source: ImageSource,
    pub(crate) metadata: ImageMetadata,
}

/// One image file as its tab sees it: it follows its own file in the worktree
/// and reloads itself when the file changes on disk.
pub(crate) struct ImageItem {
    pub(crate) file: Arc<worktree::File>,
    /// `None` when the file's latest content could not be read as an image.
    pub(crate) image: Option<Arc<LoadedImage>>,
    reload_task: Task<()>,
}

impl ImageItem {
    pub(crate) fn open(
        project: &Entity<Project>,
        path: &ProjectPath,
        cx: &mut App,
    ) -> Task<Result<Entity<Self>, Exception>> {
        let Some(worktree) = project.read(cx).worktree_for_id(path.worktree_id, cx) else {
            return Task::ready(Err(exception!("no such worktree")));
        };
        let load_file = worktree.update(cx, |worktree, cx| worktree.load_binary_file(&path.path, cx));
        cx.spawn(async move |cx| {
            let LoadedBinaryFile { file, content } = load_file.await?;
            let svg_renderer = cx.update(|cx| cx.svg_renderer());
            let image = cx.background_spawn(async move { read_image(content, &svg_renderer) }).await?;
            Ok(cx.new(|cx| {
                cx.subscribe(&worktree, Self::on_worktree_event).detach();
                Self { file, image: Some(Arc::new(image)), reload_task: Task::ready(()) }
            }))
        })
    }

    pub(crate) fn project_path(&self, cx: &App) -> ProjectPath {
        ProjectPath { worktree_id: self.file.worktree_id(cx), path: Arc::clone(self.file.path()) }
    }

    pub(crate) fn abs_path(&self, cx: &App) -> PathBuf {
        self.file.abs_path(cx)
    }

    fn on_worktree_event(&mut self, worktree: Entity<Worktree>, event: &worktree::Event, cx: &mut Context<Self>) {
        let worktree::Event::UpdatedEntries(changes) = event else {
            return;
        };
        let old_file = &self.file;
        if !changes.iter().any(|(path, entry_id, _)| Some(*entry_id) == old_file.entry_id || *path == old_file.path) {
            return;
        }

        let snapshot = worktree.read(cx).snapshot();
        let entry = old_file
            .entry_id
            .and_then(|entry_id| snapshot.entry_for_id(entry_id))
            .or_else(|| snapshot.entry_for_path(old_file.path.as_ref()));
        let new_file = match entry {
            Some(entry) => worktree::File {
                disk_state: match entry.mtime {
                    Some(mtime) => DiskState::Present { mtime, size: entry.size },
                    None => old_file.disk_state,
                },
                entry_id: Some(entry.id),
                path: Arc::clone(&entry.path),
                worktree,
            },
            None => worktree::File {
                disk_state: DiskState::Deleted,
                entry_id: old_file.entry_id,
                path: Arc::clone(&old_file.path),
                worktree,
            },
        };
        if new_file == **old_file {
            return;
        }

        let changed_on_disk =
            new_file.disk_state != old_file.disk_state && matches!(new_file.disk_state, DiskState::Present { .. });
        self.file = Arc::new(new_file);
        cx.emit(ImageItemEvent::FileHandleChanged);
        cx.notify();
        if changed_on_disk {
            self.reload(cx);
        }
    }

    /// A newer reload replaces the task, so only the latest read lands.
    fn reload(&mut self, cx: &Context<Self>) {
        let content = self.file.load_bytes(cx);
        let svg_renderer = cx.svg_renderer();
        let read = cx.background_spawn(async move {
            let content = content.await.map_err(|error| exception!(source = error, "Failed to load image content"))?;
            read_image(content, &svg_renderer)
        });
        self.reload_task = cx.spawn(async move |this, cx| {
            let image = match read.await {
                Ok(image) => Some(Arc::new(image)),
                Err(error) => {
                    log::error!("{error:#}");
                    None
                }
            };
            let result = this.update(cx, |this, cx| {
                this.image = image;
                cx.emit(ImageItemEvent::Reloaded);
                cx.notify();
            });
            if let Err(error) = result {
                log::error!("{error:#}");
            }
        });
    }
}

/// The `image` crate is built with only these decoders enabled; `svg` goes through resvg.
const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "svg"];

fn is_image_extension(extension: &str) -> bool {
    IMAGE_EXTENSIONS.contains(&extension.to_lowercase().as_str())
}

impl ProjectItem for ImageItem {
    fn try_open(
        project: &Entity<Project>,
        path: &ProjectPath,
        cx: &mut App,
    ) -> Option<Task<Result<Entity<Self>, Exception>>> {
        // A single-file worktree has an empty relative path: its extension is the root's.
        let worktree_abs_path = project.read(cx).worktree_for_id(path.worktree_id, cx)?.read(cx).abs_path();
        let extension = path.path.extension().or_else(|| worktree_abs_path.extension()?.to_str())?;
        is_image_extension(extension).then(|| Self::open(project, path, cx))
    }

    fn entry_id(&self, _: &App) -> Option<ProjectEntryId> {
        self.file.entry_id
    }

    fn project_path(&self, cx: &App) -> Option<ProjectPath> {
        Some(self.project_path(cx))
    }

    fn is_dirty(&self) -> bool {
        false
    }
}

/// Blocking. Reads a raster file's headers only (the viewer decodes the pixels) and parses an SVG.
fn read_image(content: Vec<u8>, svg_renderer: &SvgRenderer) -> Result<LoadedImage, Exception> {
    let file_size = content.len() as u64;
    let Ok(format) = image::guess_format(&content) else {
        // SVG has no magic bytes; accept content that parses as one.
        let svg = svg_renderer.parse_svg(&content)?;
        let size = svg.size();
        let metadata = ImageMetadata {
            width: f32::from(size.width).ceil() as u32,
            height: f32::from(size.height).ceil() as u32,
            file_size,
            format: ImageFormat::Svg,
            colors: None,
        };
        return Ok(LoadedImage { source: ImageSource::Svg(Box::new(svg)), metadata });
    };
    if !matches!(
        format,
        RasterImageFormat::Png | RasterImageFormat::Jpeg | RasterImageFormat::WebP | RasterImageFormat::Gif
    ) {
        return Err(exception!("Image format {format:?} not supported"));
    }

    let metadata = {
        let decoder = ImageReader::with_format(Cursor::new(&content), format).into_decoder()?;
        let (width, height) = decoder.dimensions();
        ImageMetadata {
            width,
            height,
            file_size,
            format: ImageFormat::Raster(format),
            colors: ImageColorInfo::from_color_type(decoder.color_type()),
        }
    };
    Ok(LoadedImage { source: ImageSource::Raster { bytes: content, format }, metadata })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use gpui::SvgRenderer;
    use gpui::px;
    use gpui::size;
    use image::DynamicImage;
    use image::ExtendedColorType;

    use super::ImageColorInfo;
    use super::ImageFormat;
    use super::ImageSource;
    use super::RasterImageFormat;
    use super::is_image_extension;
    use super::read_image;

    const SVG: &[u8] =
        br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="16"><rect width="24" height="16"/></svg>"#;

    #[test]
    fn is_image_extension_takes_raster_formats_and_svg_in_any_case() {
        assert!(is_image_extension("png"));
        assert!(is_image_extension("PNG"));
        assert!(is_image_extension("jpg"));
        assert!(is_image_extension("gif"));
        assert!(is_image_extension("webp"));
        assert!(is_image_extension("svg"));
        assert!(is_image_extension("SVG"));
        assert!(!is_image_extension("rs"));
        assert!(!is_image_extension(""));
    }

    #[test]
    fn color_info_counts_bits_across_channels() {
        let rgba16 = ImageColorInfo::from_color_type(ExtendedColorType::Rgba16).unwrap();
        assert_eq!((rgba16.channels, rgba16.bits_per_pixel()), (4, 64));
        let gray = ImageColorInfo::from_color_type(ExtendedColorType::L8).unwrap();
        assert_eq!((gray.channels, gray.bits_per_pixel()), (1, 8));
        assert!(ImageColorInfo::from_color_type(ExtendedColorType::Rgb32F).is_none());
    }

    #[test]
    fn read_image_parses_svg_and_takes_metadata_from_its_own_size() {
        let renderer = SvgRenderer::default();
        let image = read_image(SVG.to_vec(), &renderer).unwrap();
        let ImageSource::Svg(svg) = &image.source else { panic!("expected an SVG") };
        assert_eq!(svg.size(), size(px(24.), px(16.)));
        let metadata = image.metadata;
        assert_eq!((metadata.width, metadata.height), (24, 16));
        assert_eq!(metadata.format, ImageFormat::Svg);
        assert_eq!(metadata.file_size, SVG.len() as u64);
        assert!(metadata.colors.is_none());
        assert!(read_image(b"not an image".to_vec(), &renderer).is_err());
        let fractional = br#"<svg xmlns="http://www.w3.org/2000/svg" width="10.2" height="3"/>"#.to_vec();
        assert_eq!(read_image(fractional, &renderer).unwrap().metadata.width, 11);
    }

    #[test]
    fn read_image_takes_raster_metadata_from_the_header() {
        let renderer = SvgRenderer::default();
        let mut png = Vec::new();
        DynamicImage::new_rgb8(5, 7).write_to(&mut Cursor::new(&mut png), RasterImageFormat::Png).unwrap();
        let image = read_image(png.clone(), &renderer).unwrap();
        let ImageSource::Raster { bytes, format } = &image.source else { panic!("expected a raster image") };
        assert_eq!((bytes, *format), (&png, RasterImageFormat::Png));
        let metadata = image.metadata;
        assert_eq!((metadata.width, metadata.height, metadata.file_size), (5, 7, png.len() as u64));
        assert_eq!(metadata.format, ImageFormat::Raster(RasterImageFormat::Png));
        let colors = metadata.colors.unwrap();
        assert_eq!((colors.channels, colors.bits_per_pixel()), (3, 24));

        // Only the header is read: a file cut off inside its pixel data still reports its size.
        png.truncate(png.len() - 20);
        assert_eq!(read_image(png, &renderer).unwrap().metadata.width, 5);
    }

    #[test]
    fn read_image_refuses_formats_without_a_decoder() {
        let Err(error) = read_image(b"BM\0\0\0\0\0\0\0\0\0\0\0\0".to_vec(), &SvgRenderer::default()) else {
            panic!("a BMP was read")
        };
        assert!(error.message.contains("not supported"), "{}", error.message);
    }
}
