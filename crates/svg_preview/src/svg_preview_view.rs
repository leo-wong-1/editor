use std::mem;
use std::path::Path;
use std::sync::Arc;

use actions::DecreaseBufferFontSize;
use actions::FitToView;
use actions::IncreaseBufferFontSize;
use actions::ResetBufferFontSize;
use file_icons::FileIcons;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::Hsla;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::ParsedSvg;
use gpui::Pixels;
use gpui::Render;
use gpui::RenderImage;
use gpui::Rgba;
use gpui::SharedString;
use gpui::Size;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::Task;
use gpui::Window;
use gpui::div;
use gpui::img;
use gpui::px;
use language::Buffer;
use language::BufferEvent;
use multi_buffer::MultiBuffer;
use project::ProjectPath;
use theme::Appearance;
use theme::built_in::theme_for;
use theme::contrast::apca_contrast;
use ui::Icon;
use ui::ZoomControls;
use ui::v_flex;
use workspace::Pane;
use workspace::Workspace;
use workspace::item::Item;
use workspace::item::ItemEvent;
use workspace::notifications::NotifyResultExt as _;

// The image sits on a background box: padding inside a 1px border, margin outside it.
const BOX_PADDING: f32 = 16.;
const BOX_MARGIN: f32 = 16.;
const BOX_INSET: Pixels = px(2. * (BOX_PADDING + 1. + BOX_MARGIN));

struct PreviewImage {
    raster: Arc<RenderImage>,
    svg: Arc<ParsedSvg>,
    version: u32,
    scale: f32,
    background: Appearance,
}

/// `None` fits the pane without enlarging; `Some` is the scale itself (1 is authored size).
fn display_scale(size: Size<Pixels>, viewport: Size<Pixels>, zoom: Option<f32>) -> f32 {
    zoom.unwrap_or_else(|| {
        let width = viewport.width - BOX_INSET;
        let height = viewport.height - BOX_INSET;
        (width / size.width).min(height / size.height).min(1.)
    })
}

/// The background a drawing reads best on: the one its pixels (straight-alpha BGRA), blended over it, contrast
/// with more.
fn contrasting_background(bgra: &[u8], light: Hsla, dark: Hsla) -> Appearance {
    // 4 bits a channel: every pixel is counted, yet contrast is computed once per colour bucket.
    let mut buckets = vec![0_u32; 1 << 16];
    for pixel in bgra.as_chunks::<4>().0 {
        let [b, g, r, a] = pixel.map(usize::from);
        let alpha = (a * 15 + 127) / 255;
        buckets[(alpha << 12) | ((r >> 4) << 8) | ((g >> 4) << 4) | (b >> 4)] += 1;
    }
    let mut light_contrast = 0.;
    let mut dark_contrast = 0.;
    for (bucket, count) in buckets.into_iter().enumerate().filter(|(bucket, count)| *count > 0 && bucket >> 12 > 0) {
        let channel = |shift: usize| (((bucket >> shift) & 0xf) * 16 + 8) as f32 / 255.;
        let pixel = Hsla::from(Rgba { r: channel(8), g: channel(4), b: channel(0), a: (bucket >> 12) as f32 / 15. });
        light_contrast += apca_contrast(light.blend(pixel), light).abs() * count as f32;
        dark_contrast += apca_contrast(dark.blend(pixel), dark).abs() * count as f32;
    }
    if dark_contrast > light_contrast { Appearance::Dark } else { Appearance::Light }
}

// Bound the texture for a zoomed drawing while keeping thin strokes rasterizable.
fn raster_scale(size: Size<Pixels>, viewport: Size<Pixels>, zoom: Option<f32>) -> f32 {
    display_scale(size, viewport, zoom)
        .min(px(2048.) / size.width.max(size.height))
        .max(px(1.) / size.width.min(size.height))
}

pub struct SvgPreviewView {
    focus_handle: FocusHandle,
    buffer: Option<Entity<Buffer>>,
    current_svg: Option<Result<PreviewImage, SharedString>>,
    zoom: Option<f32>,
    viewport: Size<Pixels>,
    refresh: Task<()>,
}

impl SvgPreviewView {
    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    fn new(active_buffer: Entity<MultiBuffer>, window: &Window, cx: &mut Context<Workspace>) -> Entity<Self> {
        cx.new(|cx| {
            let buffer = active_buffer.read_with(cx, |buffer, _cx| buffer.as_singleton());

            if let Some(buffer) = &buffer {
                cx.subscribe_in(
                    buffer,
                    window,
                    |this: &mut Self, _buffer, event: &BufferEvent, window, cx| match event {
                        BufferEvent::Edited | BufferEvent::Saved => {
                            this.render_image(window, cx);
                        }
                        // lint: expect(wildcard_match) only some variants matter here
                        _ => {}
                    },
                )
                .detach();
            }

            cx.on_release_in(window, |this: &mut Self, window, _| {
                if let Some(Ok(image)) = this.current_svg.take() {
                    window.drop_image(&image.raster).ok();
                }
            })
            .detach();

            Self {
                focus_handle: cx.focus_handle(),
                buffer,
                current_svg: None,
                zoom: None,
                viewport: Size::default(),
                refresh: Task::ready(()),
            }
        })
    }

    fn render_image(&mut self, window: &Window, cx: &Context<Self>) {
        let Some(buffer) = self.buffer.as_ref() else {
            return;
        };
        let zoom = self.zoom;
        let viewport = self.viewport;
        if viewport.width <= BOX_INSET || viewport.height <= BOX_INSET {
            return;
        }

        let buffer = buffer.read(cx);
        let version = buffer.version().value();
        let cached =
            self.current_svg.as_ref().and_then(|result| result.as_ref().ok()).filter(|image| image.version == version);
        if let Some(image) = cached
            && image.scale >= raster_scale(image.svg.size(), viewport, zoom)
        {
            return;
        }

        // An unchanged drawing keeps its background, so zooming never flips it.
        let cached = cached.map(|image| (Arc::clone(&image.svg), image.background));
        let content = buffer.text_snapshot();
        let renderer = cx.svg_renderer();
        let background_task = cx.background_spawn(async move {
            let (svg, background) = if let Some((svg, background)) = cached {
                (svg, Some(background))
            } else {
                let svg = renderer.parse_svg(content.text().as_bytes());
                (Arc::new(svg.map_err(|error| SharedString::from(error.to_string()))?), None)
            };
            let scale = raster_scale(svg.size(), viewport, zoom);
            let raster = renderer.render_parsed(&svg, scale).map_err(|error| SharedString::from(error.to_string()))?;
            let background = background.unwrap_or_else(|| {
                let [light, dark] = [Appearance::Light, Appearance::Dark]
                    .map(|appearance| theme_for(appearance).colors().editor_background);
                contrasting_background(raster.as_bytes(0).unwrap_or_default(), light, dark)
            });
            Ok::<_, SharedString>(PreviewImage { raster, svg, version, scale, background })
        });

        self.refresh = cx.spawn_in(window, async move |this, cx| {
            let result = background_task.await;

            this.update_in(cx, |view, window, cx| {
                view.set_current(Some(result), window, cx);
            })
            .ok();
        });
    }

    pub fn open_for_project_path(
        project_path: ProjectPath,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let open_buffer = workspace.project().update(cx, |project, cx| project.open_buffer(project_path, cx));

        cx.spawn_in(window, async move |workspace, cx| {
            let Some(buffer) = open_buffer.await.notify_workspace_async_err(workspace.clone(), cx) else {
                return;
            };

            workspace
                .update_in(cx, |workspace, window, cx| {
                    let buffer = cx.new(|cx| MultiBuffer::singleton(buffer, cx));
                    let pane = workspace.shown_pane().clone();
                    Self::open_preview_in_pane(buffer, pane, window, cx);
                })
                .ok();
        })
        .detach();
    }

    fn scale(&self) -> Option<f32> {
        let image = self.current_svg.as_ref()?.as_ref().ok()?;
        Some(display_scale(image.svg.size(), self.viewport, self.zoom))
    }

    fn set_zoom(&mut self, zoom: Option<f32>, window: &Window, cx: &mut Context<Self>) {
        if zoom != self.zoom {
            self.zoom = zoom;
            self.render_image(window, cx);
            cx.notify();
        }
    }

    fn zoom_in(&mut self, _: &IncreaseBufferFontSize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(zoom) = self.scale().and_then(ZoomControls::next_zoom_in) {
            self.set_zoom(Some(zoom), window, cx);
        }
    }

    fn zoom_out(&mut self, _: &DecreaseBufferFontSize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(zoom) = self.scale().and_then(ZoomControls::next_zoom_out) {
            self.set_zoom(Some(zoom), window, cx);
        }
    }

    fn reset_zoom(&mut self, _: &ResetBufferFontSize, window: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(Some(1.), window, cx);
    }

    fn fit_to_view(&mut self, _: &FitToView, window: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(None, window, cx);
    }

    fn set_current(
        &mut self,
        image: Option<Result<PreviewImage, SharedString>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(Ok(image)) = mem::replace(&mut self.current_svg, image) {
            window.drop_image(&image.raster).ok();
        }
        cx.notify();
    }

    fn find_existing_preview_item_idx(pane: &Pane, buffer: &Entity<MultiBuffer>, cx: &App) -> Option<usize> {
        let buffer_id = buffer.read(cx).as_singleton()?.entity_id();
        let view = pane
            .items_of_type::<SvgPreviewView>()
            .find(|view| view.read(cx).buffer.as_ref().is_some_and(|buffer| buffer.entity_id() == buffer_id))?;
        pane.index_for_item(&view)
    }

    pub fn is_svg_path(path: &Path) -> bool {
        path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
    }

    pub(crate) fn is_svg_file(buffer: &Entity<MultiBuffer>, cx: &App) -> bool {
        buffer
            .read(cx)
            .as_singleton()
            .and_then(|buffer| buffer.read(cx).file())
            .is_some_and(|file| Self::is_svg_path(Path::new(file.file_name(cx))))
    }

    pub(crate) fn open_preview_in_pane(
        buffer: Entity<MultiBuffer>,
        pane: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        Self::activate_or_add_preview(buffer, pane, true, window, cx);
    }

    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    pub(crate) fn open_preview_to_the_side_of_pane(
        workspace: &mut Workspace,
        buffer: Entity<MultiBuffer>,
        origin_pane: Entity<Pane>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let target_pane = workspace.adjacent_pane_of(&origin_pane, window, cx);
        Self::activate_or_add_preview(buffer, target_pane, false, window, cx);
    }

    #[expect(clippy::needless_pass_by_value, reason = "gpui handles are passed by value")]
    fn activate_or_add_preview(
        buffer: Entity<MultiBuffer>,
        pane: Entity<Pane>,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let existing_view_idx = Self::find_existing_preview_item_idx(pane.read(cx), &buffer, cx);
        if let Some(existing_view_idx) = existing_view_idx {
            pane.update(cx, |pane, cx| {
                pane.activate_item(existing_view_idx, focus, focus, window, cx);
            });
        } else {
            let view = Self::new(buffer, window, cx);
            pane.update(cx, |pane, cx| pane.add_item(Box::new(view), focus, focus, None, window, cx));
        }
        cx.notify();
    }
}

impl Render for SvgPreviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::theme().colors();
        let background = match &self.current_svg {
            Some(Ok(image)) => image.background,
            Some(Err(_)) | None => Appearance::Light,
        };
        let canvas_colors = theme_for(background).colors();
        let viewport = self.viewport;
        let view = cx.weak_entity();
        let controls = self.scale().map(|scale| ZoomControls::new(self.focus_handle.clone(), scale));

        v_flex()
            .on_children_prepainted(move |children, window, cx| {
                let canvas_size = children[0].size;
                if canvas_size != viewport {
                    let view = view.clone();
                    window.defer(cx, move |window, cx| {
                        view.update(cx, |view, cx| {
                            view.viewport = canvas_size;
                            view.render_image(window, cx);
                            cx.notify();
                        })
                        .ok();
                    });
                }
            })
            .id("SvgPreview")
            .key_context("SvgPreview")
            .track_focus(&self.focus_handle)
            .action_table(&cx.entity(), &SVG_PREVIEW_VIEW_ACTIONS)
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(colors.editor_background)
            .child(v_flex().id("svg-canvas").size_full().items_start().overflow_scroll().map(|canvas| {
                match &self.current_svg {
                    Some(Ok(image)) => {
                        let intrinsic = image.svg.size();
                        let scale = display_scale(intrinsic, viewport, self.zoom);
                        let size = intrinsic.map(|length| length * scale);
                        canvas.child(
                            div()
                                .flex_none()
                                .ml((viewport.width - size.width - BOX_INSET).max(px(0.)) / 2.)
                                .mt((viewport.height - size.height - BOX_INSET).max(px(0.)) / 2.)
                                .p(px(BOX_MARGIN))
                                .child(
                                    div()
                                        .p(px(BOX_PADDING))
                                        .rounded_md()
                                        .border_1()
                                        .border_color(colors.border)
                                        .bg(canvas_colors.editor_background)
                                        .text_color(canvas_colors.text)
                                        .child(img(Arc::clone(&image.raster)).w(size.width).h(size.height)),
                                ),
                        )
                    }
                    Some(Err(error)) => canvas.child(div().m_auto().p_4().child(error.clone())),
                    None => canvas.child(div().m_auto().p_4().child("No SVG file selected")),
                }
            }))
            .children(controls)
    }
}

static SVG_PREVIEW_VIEW_ACTIONS: std::sync::LazyLock<gpui::ActionTable<SvgPreviewView>> =
    std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<SvgPreviewView>::default();
        t.add(SvgPreviewView::zoom_in);
        t.add(SvgPreviewView::zoom_out);
        t.add(SvgPreviewView::reset_zoom);
        t.add(SvgPreviewView::fit_to_view);
        t
    });

impl Focusable for SvgPreviewView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<()> for SvgPreviewView {}

impl Item for SvgPreviewView {
    type Event = ();

    fn tab_icon(&self, _window: &Window, cx: &App) -> Option<Icon> {
        let icon = self
            .buffer
            .as_ref()
            .and_then(|buffer| buffer.read(cx).file())
            .map_or(icons::IMAGE, |file| FileIcons::get_icon(file.path().as_std_path()));
        Some(Icon::new(icon))
    }

    fn tab_content_text(&self, _detail: usize, cx: &App) -> SharedString {
        self.buffer
            .as_ref()
            .and_then(|svg_path| svg_path.read(cx).file())
            .map_or_else(|| "SVG Preview".into(), |name| format!("Preview {}", name.file_name(cx)).into())
    }

    fn to_item_events(_event: &Self::Event, _f: &mut dyn FnMut(ItemEvent)) {}
}

#[cfg(test)]
mod tests {
    use gpui::Hsla;
    use gpui::px;
    use gpui::rgb;
    use gpui::size;
    use theme::Appearance;

    use super::BOX_INSET;
    use super::contrasting_background;
    use super::display_scale;
    use super::raster_scale;

    // A pane whose area inside the background box inset is 800x600.
    fn pane() -> gpui::Size<gpui::Pixels> {
        size(px(800.) + BOX_INSET, px(600.) + BOX_INSET)
    }

    #[test]
    fn fit_shrinks_to_the_pane_but_never_enlarges_and_zoom_is_the_scale_itself() {
        let pane = pane();
        let icon = size(px(16.), px(24.));
        assert_eq!(display_scale(icon, pane, None), 1.);
        assert_eq!(display_scale(icon, pane, Some(16.)), 16.);
        assert_eq!(display_scale(size(px(3200.), px(400.)), pane, None), 0.25);
        assert_eq!(display_scale(size(px(3200.), px(400.)), pane, Some(1.)), 1.);
        assert_eq!(display_scale(size(px(40.), px(2400.)), pane, None), 0.25);
    }

    #[test]
    fn fitted_drawing_and_its_background_box_fill_the_pane() {
        let drawing = size(px(1600.), px(400.));
        let width = drawing.width * display_scale(drawing, pane(), None);
        assert_eq!(width + BOX_INSET, pane().width);
        assert_eq!(BOX_INSET, px(66.));
    }

    #[test]
    fn raster_detail_follows_icon_zoom_and_limits_large_drawings() {
        let pane = pane();
        assert_eq!(raster_scale(size(px(16.), px(24.)), pane, Some(16.)), 16.);
        assert_eq!(raster_scale(size(px(1024.), px(400.)), pane, Some(16.)), 2.);
        assert_eq!(raster_scale(size(px(1.), px(10.)), pane, Some(0.25)), 1.);
    }

    #[test]
    fn background_is_the_one_the_drawing_contrasts_with_more() {
        let light = Hsla::from(rgb(0x00ff_ffff));
        let dark = Hsla::from(rgb(0x0020_2020));
        let background = |bgra: &[u8]| contrasting_background(bgra, light, dark);
        let transparent = [0, 0, 0, 0];
        let white = [255, 255, 255, 255];
        let black = [0, 0, 0, 255];
        assert_eq!(background(&[]), Appearance::Light);
        assert_eq!(background(&transparent), Appearance::Light);
        assert_eq!(background(&[black, transparent].concat()), Appearance::Light);
        assert_eq!(background(&[white, transparent].concat()), Appearance::Dark);
        assert_eq!(background(&[white, black, black].concat()), Appearance::Light);
        // Blue channel first: a saturated dark blue reads better on light.
        assert_eq!(background(&[160, 0, 0, 255]), Appearance::Light);
        // A faint black pixel is outweighed by an opaque white one.
        assert_eq!(background(&[[0, 0, 0, 40], white].concat()), Appearance::Dark);
        // Translucent grey blends into the dark background but still shows on the light one.
        assert_eq!(background(&[168, 168, 168, 64]), Appearance::Light);
    }
}
