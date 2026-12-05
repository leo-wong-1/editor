use gpui::Context;
use gpui::Entity;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::Styled as _;
use gpui::Subscription;
use gpui::Window;
use gpui::div;
use project::image_store::ImageFormat;
use project::image_store::ImageMetadata;
use project::image_store::RasterImageFormat;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use util::size::format_file_size;
use workspace::ItemHandle;
use workspace::StatusItemView;
use workspace::Workspace;

use crate::ImageView;

pub struct ImageInfo {
    metadata: Option<ImageMetadata>,
    observe_active_image: Option<Subscription>,
    observe_image_item: Option<Subscription>,
}

impl ImageInfo {
    pub const fn new(_workspace: &Workspace) -> Self {
        Self { metadata: None, observe_active_image: None, observe_image_item: None }
    }

    fn update_metadata(&mut self, image_view: &Entity<ImageView>, cx: &mut Context<Self>) {
        let image_item = image_view.read(cx).image_item.clone();
        let current_metadata = image_item.read(cx).image_metadata;
        if current_metadata.is_some() {
            self.metadata = current_metadata;
            cx.notify();
        } else {
            self.observe_image_item = Some(cx.observe(&image_item, |this, item, cx| {
                this.metadata = item.read(cx).image_metadata;
                cx.notify();
            }));
        }
    }
}

impl Render for ImageInfo {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let Some(metadata) = self.metadata.as_ref() else {
            return div().hidden();
        };

        let mut components = Vec::new();
        components.push(format!("{}x{}", metadata.width, metadata.height));
        components.push(format_file_size(metadata.file_size, false));

        if let Some(colors) = metadata.colors {
            components.push(format!("{} channels, {} bits per pixel", colors.channels, colors.bits_per_pixel()));
        }

        components.push(
            match metadata.format {
                ImageFormat::Svg => "SVG",
                ImageFormat::Raster(format) => match format {
                    RasterImageFormat::Png => "PNG",
                    RasterImageFormat::Jpeg => "JPEG",
                    RasterImageFormat::Gif => "GIF",
                    RasterImageFormat::WebP => "WebP",
                    _ => "Unknown",
                },
            }
            .to_owned(),
        );

        div().child(Label::new(components.join(" • ")).size(LabelSize::Small))
    }
}

impl StatusItemView for ImageInfo {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.observe_active_image = None;
        self.observe_image_item = None;

        if let Some(image_view) = active_pane_item.and_then(|item| item.act_as::<ImageView>(cx)) {
            self.update_metadata(&image_view, cx);

            self.observe_active_image = Some(cx.observe(&image_view, |this, view, cx| {
                this.update_metadata(&view, cx);
            }));
        } else {
            self.metadata = None;
        }
        cx.notify();
    }
}
