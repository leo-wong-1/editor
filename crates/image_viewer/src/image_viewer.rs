use std::mem;
use std::path::PathBuf;

use exception::Exception;
use exception::exception;
use git::status::FileStatus;
use workspace::item::ItemBufferKind;
use workspace::item::ItemEvent;
mod decode;
mod image_info;
mod image_item;

use std::path::Path;
use std::sync::Arc;

use actions::DecreaseBufferFontSize;
use actions::FitToView;
use actions::IncreaseBufferFontSize;
use actions::ResetBufferFontSize;
use actions::editor::RevealInFileManager;
use editor::Editor;
use editor::items::entry_git_aware_label_color;
use file_icons::FileIcons;
use gpui::AnyElement;
use gpui::App;
use gpui::AppContext as _;
use gpui::Bounds;
use gpui::Context;
use gpui::DispatchPhase;
use gpui::Element;
use gpui::ElementId;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::GlobalElementId;
use gpui::Hsla;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::LayoutId;
use gpui::MouseButton;
use gpui::MouseDownEvent;
use gpui::MouseMoveEvent;
use gpui::MouseUpEvent;
use gpui::ParentElement as _;
use gpui::PinchEvent;
use gpui::Pixels;
use gpui::Point;
use gpui::Render;
use gpui::RenderImage;
use gpui::Rgba;
use gpui::ScrollDelta;
use gpui::ScrollWheelEvent;
use gpui::SharedString;
use gpui::Style;
use gpui::Styled as _;
use gpui::SvgRenderer;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui::actions;
use gpui::checkerboard;
use gpui::div;
use gpui::img;
use gpui::point;
use gpui::px;
use gpui::relative;
use gpui::size;
use language::File as _;
use multi_buffer::MultiBuffer;
use path::PathExt as _;
use project::Project;
use project::ProjectPath;
use theme::Appearance;
use theme::built_in::theme_for;
use theme::contrast::apca_contrast;
use ui::ButtonCommon as _;
use ui::Clickable as _;
use ui::Icon;
use ui::IconButton;
use ui::Label;
use ui::LabelCommon;
use ui::Toggleable as _;
use ui::Tooltip;
use ui::ZoomControls;
use ui::h_flex;
use ui::rems_from_px;
use workspace::Pane;
use workspace::Workspace;
use workspace::invalid_item_view::InvalidItemView;
use workspace::item::Item;
use workspace::item::ProjectItem;
use workspace::item::SerializableItem;
use workspace::item::TabContentParams;

pub use crate::image_info::ImageInfo;
use crate::image_item::ImageFormat;
use crate::image_item::ImageItem;
use crate::image_item::ImageItemEvent;
use crate::image_item::ImageMetadata;
use crate::image_item::ImageSource;
use crate::image_item::LoadedImage;

actions!(
    image_viewer,
    [
        /// Switches an SVG image's tab between the image and its XML source.
        ToggleSource,
    ]
);

const SCROLL_LINE_MULTIPLIER: f32 = 20.0;
const BASE_SQUARE_SIZE: f32 = 32.0;

struct ImageView {
    image_item: Entity<ImageItem>,
    project: Entity<Project>,
    focus_handle: FocusHandle,
    zoom_level: f32,
    pan_offset: Point<Pixels>,
    last_mouse_position: Option<Point<Pixels>>,
    container_bounds: Option<Bounds<Pixels>>,
    /// The revision last handed to the decoder, and the scale it was rasterized at (1 unless an SVG).
    requested: Option<(Arc<LoadedImage>, f32)>,
    decode_task: Task<()>,
    /// Stays on screen while a reloaded file decodes; `None` until the first decode and after a failed one.
    decoded: Option<Decoded>,
    /// The SVG's XML in a read-only editor, shown in place of the image.
    source: Option<Entity<Editor>>,
    open_source_task: Task<()>,
}

/// Pixels with the revision they came from, so the size, status bar and background never describe another.
struct Decoded {
    loaded: Arc<LoadedImage>,
    image: Arc<RenderImage>,
    background: Appearance,
}

/// What an SVG is rasterized at for `zoom`: the next power of two, so a zoom gesture rasterizes rarely,
/// bounded to limit the texture of a large drawing and keep thin strokes of a tiny one.
fn svg_raster_scale((width, height): (u32, u32), zoom: f32) -> f32 {
    let long = width.max(height).max(1) as f32;
    let short = width.min(height).max(1) as f32;
    zoom.log2().ceil().exp2().min(2048. / long).max(1. / short)
}

/// The background an image reads best on: the one its pixels (straight-alpha BGRA), blended over it, contrast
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

/// The background already decided for `image`, so zooming never flips it; a reload decides again.
fn kept_background(decoded: Option<&Decoded>, image: &Arc<LoadedImage>) -> Option<Appearance> {
    decoded.filter(|decoded| Arc::ptr_eq(&decoded.loaded, image)).map(|decoded| decoded.background)
}

/// Blocking: `scale` applies to an SVG only.
fn decode(
    image: &LoadedImage,
    scale: f32,
    background: Option<Appearance>,
    renderer: &SvgRenderer,
) -> Result<(Arc<RenderImage>, Appearance), Exception> {
    let render_image = match &image.source {
        ImageSource::Svg(svg) => renderer.render_parsed(svg, scale)?,
        ImageSource::Raster { bytes, format } => decode::decode_raster(bytes, *format)?,
    };
    let background = background.unwrap_or_else(|| {
        let [light, dark] =
            [Appearance::Light, Appearance::Dark].map(|appearance| theme_for(appearance).colors().editor_background);
        contrasting_background(render_image.as_bytes(0).unwrap_or_default(), light, dark)
    });
    Ok((render_image, background))
}

impl ImageView {
    const fn is_dragging(&self) -> bool {
        self.last_mouse_position.is_some()
    }

    /// What is on screen: the decoded revision, or the file's latest one while nothing is decoded.
    fn shown(&self, cx: &App) -> Option<Arc<LoadedImage>> {
        self.decoded
            .as_ref()
            .map(|decoded| &decoded.loaded)
            .or_else(|| self.image_item.read(cx).image.as_ref())
            .cloned()
    }

    fn metadata(&self, cx: &App) -> Option<ImageMetadata> {
        self.shown(cx).map(|image| image.metadata)
    }

    fn image_size(&self, cx: &App) -> Option<(u32, u32)> {
        self.metadata(cx).map(|metadata| (metadata.width, metadata.height))
    }

    /// Decodes off the main thread, since a user's file can be large or broken. An SVG is also rasterized
    /// again once the zoom outgrows its pixels, so it stays sharp.
    fn decode_if_changed(&mut self, cx: &Context<Self>) {
        let Some(image) = self.image_item.read(cx).image.clone() else {
            return;
        };
        let scale = match image.source {
            ImageSource::Svg(_) => svg_raster_scale((image.metadata.width, image.metadata.height), self.zoom_level),
            ImageSource::Raster { .. } => 1.,
        };
        if self
            .requested
            .as_ref()
            .is_some_and(|(requested, requested_scale)| Arc::ptr_eq(requested, &image) && scale <= *requested_scale)
        {
            return;
        }
        self.requested = Some((Arc::clone(&image), scale));
        let background = kept_background(self.decoded.as_ref(), &image);
        let svg_renderer = cx.svg_renderer();
        let decode = cx.background_spawn({
            let image = Arc::clone(&image);
            async move { decode(&image, scale, background, &svg_renderer) }
        });
        self.decode_task = cx.spawn(async move |this, cx| {
            let result = decode.await;
            this.update(cx, |this, cx| {
                let decoded = match result {
                    Ok((render_image, background)) => Some(Decoded { loaded: image, image: render_image, background }),
                    Err(error) => {
                        log::error!("{error:#}");
                        None
                    }
                };
                this.set_decoded(decoded, cx);
            })
            .ok();
        });
    }

    fn set_decoded(&mut self, decoded: Option<Decoded>, cx: &mut Context<Self>) {
        if let Some(previous) = mem::replace(&mut self.decoded, decoded) {
            cx.drop_image(previous.image, None);
        }
        cx.notify();
    }

    fn new(image_item: Entity<ImageItem>, project: Entity<Project>, window: &Window, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&image_item, Self::on_image_event).detach();
        cx.on_release_in(window, |this, window, cx| {
            if let Some(decoded) = this.decoded.take() {
                cx.drop_image(decoded.image, Some(window));
            }
        })
        .detach();

        let mut this = Self {
            image_item,
            project,
            focus_handle: cx.focus_handle(),
            zoom_level: 1.0,
            pan_offset: Point::default(),
            last_mouse_position: None,
            container_bounds: None,
            requested: None,
            decode_task: Task::ready(()),
            decoded: None,
            source: None,
            open_source_task: Task::ready(()),
        };
        // Start decoding before the first frame, so the view rarely shows up empty.
        this.decode_if_changed(cx);
        this
    }

    fn on_image_event(&mut self, _: Entity<ImageItem>, _: &ImageItemEvent, cx: &mut Context<Self>) {
        if self.image_item.read(cx).image.is_none() {
            // The file can no longer be read as an image: show none, and decode whatever comes next.
            self.requested = None;
            self.decode_task = Task::ready(());
            self.set_decoded(None, cx);
        }
        cx.emit(ImageViewEvent::TitleChanged);
        cx.notify();
    }

    fn zoom_in(&mut self, _: &IncreaseBufferFontSize, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(zoom) = ZoomControls::next_zoom_in(self.zoom_level) {
            self.set_zoom(zoom, None, cx);
        }
    }

    fn zoom_out(&mut self, _: &DecreaseBufferFontSize, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(zoom) = ZoomControls::next_zoom_out(self.zoom_level) {
            self.set_zoom(zoom, None, cx);
        }
    }

    fn reset_zoom(&mut self, _: &ResetBufferFontSize, _window: &mut Window, cx: &mut Context<Self>) {
        self.zoom_level = 1.0;
        self.pan_offset = Point::default();
        cx.notify();
    }

    fn fit_to_view(&mut self, _: &FitToView, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some((bounds, image_size)) = self.container_bounds.zip(self.image_size(cx)) {
            self.zoom_level = ImageView::compute_fit_to_view_zoom(bounds, image_size);
            self.pan_offset = Point::default();
            cx.notify();
        }
    }

    fn compute_fit_to_view_zoom(container_bounds: Bounds<Pixels>, image_size: (u32, u32)) -> f32 {
        let (image_width, image_height) = image_size;
        let container_width: f32 = container_bounds.size.width.into();
        let container_height: f32 = container_bounds.size.height.into();
        let scale_x = container_width / image_width as f32;
        let scale_y = container_height / image_height as f32;
        scale_x.min(scale_y).min(1.0)
    }

    fn reveal_in_file_manager(&mut self, _: &RevealInFileManager, _window: &mut Window, cx: &mut Context<Self>) {
        let path = self.image_item.read(cx).abs_path(cx);
        self.project.update(cx, |project, cx| project.reveal_path(&path, cx));
    }

    const fn shows_image(&self, _: &App) -> bool {
        self.source.is_none()
    }

    /// By the content when it could be read, so the source of a broken SVG can still be looked at.
    fn is_svg(&self, cx: &App) -> bool {
        self.metadata(cx).map_or_else(
            || is_svg_path(&self.image_item.read(cx).abs_path(cx)),
            |metadata| metadata.format == ImageFormat::Svg,
        )
    }

    /// The source is for looking at: the editor is read-only, so the tab never holds unsaved changes.
    fn toggle_source(&mut self, _: &ToggleSource, window: &mut Window, cx: &mut Context<Self>) {
        self.open_source_task = Task::ready(());
        if self.source.take().is_some() {
            self.focus_handle.focus(window, cx);
            cx.notify();
            return;
        }
        let project_path = self.image_item.read(cx).project_path(cx);
        let project = self.project.clone();
        let open_buffer = project.update(cx, |project, cx| project.open_buffer(project_path, cx));
        self.open_source_task = cx.spawn_in(window, async move |this, cx| {
            let buffer = match open_buffer.await {
                Ok(buffer) => buffer,
                Err(error) => {
                    log::error!("{error:#}");
                    return;
                }
            };
            this.update_in(cx, |this, window, cx| {
                // `Editor::full` has no minimap, which the toggle button would cover.
                let buffer = cx.new(|cx| MultiBuffer::singleton(buffer, cx));
                let editor = cx.new(|cx| {
                    let mut editor = Editor::full(buffer, Some(project), window, cx);
                    editor.set_read_only(true);
                    editor
                });
                editor.focus_handle(cx).focus(window, cx);
                this.source = Some(editor);
                cx.notify();
            })
            .ok();
        });
    }

    fn set_zoom(&mut self, new_zoom: f32, zoom_center: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let old_zoom = self.zoom_level;
        self.zoom_level = clamped_zoom(old_zoom, new_zoom);

        if let Some((center, bounds)) = zoom_center.zip(self.container_bounds) {
            let relative_center = point(
                center.x - bounds.origin.x - bounds.size.width / 2.0,
                center.y - bounds.origin.y - bounds.size.height / 2.0,
            );

            self.pan_offset = zoomed_pan(self.pan_offset, relative_center, self.zoom_level / old_zoom);
        }

        cx.notify();
    }

    fn handle_scroll_wheel(&mut self, event: &ScrollWheelEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if event.modifiers.control || event.modifiers.platform {
            let delta: f32 = match event.delta {
                ScrollDelta::Pixels(pixels) => pixels.y.into(),
                ScrollDelta::Lines(lines) => lines.y * SCROLL_LINE_MULTIPLIER,
            };
            let zoom_factor = if delta > 0.0 { 1.0 + delta.abs() * 0.01 } else { 1.0 / (1.0 + delta.abs() * 0.01) };
            self.set_zoom(self.zoom_level * zoom_factor, Some(event.position), cx);
        } else {
            let delta = match event.delta {
                ScrollDelta::Pixels(pixels) => pixels,
                ScrollDelta::Lines(lines) => lines.map(|d| px(d * SCROLL_LINE_MULTIPLIER)),
            };
            self.pan_offset += delta;
            cx.notify();
        }
    }

    fn handle_mouse_down(&mut self, event: &MouseDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if event.button == MouseButton::Left || event.button == MouseButton::Middle {
            self.last_mouse_position = Some(event.position);
            cx.notify();
        }
    }

    fn handle_mouse_up(&mut self, _event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        self.last_mouse_position = None;
        cx.notify();
    }

    fn handle_mouse_move(&mut self, event: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.is_dragging() {
            if let Some(last_pos) = self.last_mouse_position {
                let delta = event.position - last_pos;
                self.pan_offset += delta;
            }
            self.last_mouse_position = Some(event.position);
            cx.notify();
        }
    }

    fn handle_pinch(&mut self, event: &PinchEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let zoom_factor = 1.0 + event.delta;
        self.set_zoom(self.zoom_level * zoom_factor, Some(event.position), cx);
    }
}

/// Keeps a zoom within the limits without moving one that is already past them: an image fitted below the
/// minimum doesn't grow when zoomed out.
fn clamped_zoom(old_zoom: f32, new_zoom: f32) -> f32 {
    if new_zoom < old_zoom {
        new_zoom.max(old_zoom.min(ZoomControls::MIN_ZOOM))
    } else {
        new_zoom.min(old_zoom.max(ZoomControls::MAX_ZOOM))
    }
}

/// The pan that keeps the point under `center` (relative to the container's centre) in place across a zoom.
fn zoomed_pan(pan_offset: Point<Pixels>, center: Point<Pixels>, zoom_ratio: f32) -> Point<Pixels> {
    pan_offset + (center - pan_offset) * (1.0 - zoom_ratio)
}

struct ImageContentElement {
    image_view: Entity<ImageView>,
}

impl ImageContentElement {
    const fn new(image_view: Entity<ImageView>) -> Self {
        Self { image_view }
    }
}

impl IntoElement for ImageContentElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for ImageContentElement {
    type RequestLayoutState = ();
    type PrepaintState = Option<(AnyElement, bool)>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (
            window.request_layout(
                &Style { size: size(relative(1.).into(), relative(1.).into()), ..Default::default() },
                [],
                cx,
            ),
            (),
        )
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        // Asks for the decode first: it needs the zoom, and the view may have been created hidden.
        self.image_view.update(cx, |this, cx| this.decode_if_changed(cx));
        let image_view = self.image_view.read(cx);
        let (width, height) = image_view.image_size(cx)?;

        let first_layout = image_view.container_bounds.is_none();

        let initial_zoom_level = first_layout.then(|| ImageView::compute_fit_to_view_zoom(bounds, (width, height)));

        let zoom_level = initial_zoom_level.unwrap_or(image_view.zoom_level);

        let pan_offset = image_view.pan_offset;
        let border_color = theme::theme().colors().border;
        let canvas_colors =
            image_view.decoded.as_ref().map_or_else(theme::theme, |decoded| theme_for(decoded.background)).colors();

        let is_dragging = image_view.is_dragging();

        let scaled_width = px(width as f32 * zoom_level);
        let scaled_height = px(height as f32 * zoom_level);
        let left = bounds.size.width / 2.0 - (scaled_width / 2.0) + pan_offset.x;
        let top = bounds.size.height / 2.0 - (scaled_height / 2.0) + pan_offset.y;

        let render_image = self.image_view.update(cx, |this, _| {
            this.container_bounds = Some(bounds);
            if let Some(initial_zoom_level) = initial_zoom_level {
                this.zoom_level = initial_zoom_level;
            }
            this.decoded.as_ref().map(|decoded| Arc::clone(&decoded.image))
        });

        let mut image_content = div()
            .relative()
            .size_full()
            .child(
                div()
                    .absolute()
                    .left(left)
                    .top(top)
                    .w(scaled_width)
                    .h(scaled_height)
                    .child(
                        div()
                            .size_full()
                            .absolute()
                            .top_0()
                            .left_0()
                            .bg(canvas_colors.editor_background)
                            .child(
                                div()
                                    .size_full()
                                    .bg(checkerboard(canvas_colors.panel_background, BASE_SQUARE_SIZE * zoom_level)),
                            )
                            .border_1()
                            .border_color(border_color),
                    )
                    .children(render_image.map(|render_image| {
                        img(render_image).id(("image-viewer-image", self.image_view.entity_id())).size_full()
                    })),
            )
            .into_any_element();

        image_content.prepaint_as_root(bounds.origin, bounds.size.into(), window, cx);
        Some((image_content, is_dragging))
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some((mut element, is_dragging)) = prepaint.take() else {
            return;
        };

        if is_dragging {
            let image_view = self.image_view.downgrade();
            window.on_mouse_event(move |_event: &MouseUpEvent, phase, _window, cx| {
                if phase == DispatchPhase::Bubble
                    && let Some(entity) = image_view.upgrade()
                {
                    entity.update(cx, |this, cx| {
                        this.last_mouse_position = None;
                        cx.notify();
                    });
                }
            });
        }

        element.paint(window, cx);
    }
}

enum ImageViewEvent {
    TitleChanged,
}

impl EventEmitter<ImageViewEvent> for ImageView {}

impl Item for ImageView {
    type Event = ImageViewEvent;

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
        match event {
            ImageViewEvent::TitleChanged => {
                f(ItemEvent::UpdateTab);
                f(ItemEvent::UpdateActivePath);
            }
        }
    }

    fn for_each_project_item(&self, cx: &App, f: &mut dyn FnMut(gpui::EntityId, &dyn project::ProjectItem)) {
        f(self.image_item.entity_id(), self.image_item.read(cx));
    }

    fn tab_tooltip_text(&self, cx: &App) -> Option<SharedString> {
        let abs_path = self.image_item.read(cx).abs_path(cx);
        let file_path = abs_path.compact().to_string_lossy().into_owned();
        Some(file_path.into())
    }

    fn tab_content(&self, params: TabContentParams, _window: &Window, cx: &App) -> AnyElement {
        let project_path = self.image_item.read(cx).project_path(cx);

        let git_status = self
            .project
            .read(cx)
            .git_store()
            .read(cx)
            .status_for_project_path(&project_path, cx)
            .map_or_default(FileStatus::summary);
        let label_color = self.project.read(cx).entry_for_path(&project_path, cx).map_or_else(
            || params.text_color(),
            |entry| entry_git_aware_label_color(git_status, entry.is_ignored, params.selected),
        );

        Label::new(self.tab_content_text(params.detail.unwrap_or_default(), cx))
            .single_line()
            .color(label_color)
            .when(params.preview, LabelCommon::italic)
            .into_any_element()
    }

    fn tab_content_text(&self, _: usize, cx: &App) -> SharedString {
        self.image_item.read(cx).file.file_name(cx).to_owned().into()
    }

    fn tab_icon(&self, _: &Window, cx: &App) -> Option<Icon> {
        let path = self.image_item.read(cx).abs_path(cx);
        Some(Icon::new(FileIcons::get_icon(&path)))
    }

    fn has_deleted_file(&self, cx: &App) -> bool {
        self.image_item.read(cx).file.disk_state().is_deleted()
    }

    fn buffer_kind(&self, _: &App) -> ItemBufferKind {
        ItemBufferKind::Singleton
    }
}

impl SerializableItem for ImageView {
    fn serialized_item_kind() -> &'static str {
        "ImageView"
    }

    fn deserialize(
        project: Entity<Project>,
        _workspace: WeakEntity<Workspace>,
        state: serde_json::Value,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Entity<Self>, Exception>> {
        window.spawn(cx, async move |cx| {
            let SerializedImageView { abs_path } = serde_json::from_value(state)
                .map_err(|error| exception!(source = error, "deserializing image viewer state"))?;

            let (worktree, relative_path) = project
                .update(cx, |project, cx| project.find_or_create_worktree(abs_path.clone(), false, cx))
                .await
                .map_err(|error| exception!(source = error, "Path not found"))?;
            let worktree_id = worktree.update(cx, |worktree, _cx| worktree.id());

            let project_path = ProjectPath { worktree_id, path: relative_path };

            let image_item = cx.update(|_, cx| ImageItem::open(&project, &project_path, cx))?.await?;

            cx.update(|window, cx| Ok(cx.new(|cx| ImageView::new(image_item, project, window, cx))))?
        })
    }

    fn serialize(&self, _workspace: &Workspace, cx: &App) -> Option<serde_json::Value> {
        let abs_path = self.image_item.read(cx).abs_path(cx);
        match serde_json::to_value(SerializedImageView { abs_path }) {
            Ok(value) => Some(value),
            Err(error) => {
                log::error!("{error:#}");
                None
            }
        }
    }

    fn should_serialize(&self, _event: &Self::Event) -> bool {
        false
    }
}

impl EventEmitter<()> for ImageView {}
impl Focusable for ImageView {
    /// The source editor takes the keyboard while it is shown.
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.source.as_ref().map_or_else(|| self.focus_handle.clone(), |source| source.focus_handle(cx))
    }
}

static IMAGE_VIEW_ACTIONS: std::sync::LazyLock<gpui::ActionTable<ImageView>> = std::sync::LazyLock::new(|| {
    let mut t = gpui::ActionTable::<ImageView>::default();
    t.add_if(ImageView::shows_image, ImageView::zoom_in);
    t.add_if(ImageView::shows_image, ImageView::zoom_out);
    t.add_if(ImageView::shows_image, ImageView::reset_zoom);
    t.add_if(ImageView::shows_image, ImageView::fit_to_view);
    t.add(ImageView::reveal_in_file_manager);
    t.add_if(ImageView::is_svg, ImageView::toggle_source);
    t
});

impl Render for ImageView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = theme::theme().colors();
        let content = match &self.source {
            Some(source) => source.clone().into_any_element(),
            None => div()
                .id("image-container")
                .size_full()
                .overflow_hidden()
                .cursor(if self.is_dragging() { gpui::CursorStyle::ClosedHand } else { gpui::CursorStyle::OpenHand })
                .on_scroll_wheel(cx.listener(Self::handle_scroll_wheel))
                .on_pinch(cx.listener(Self::handle_pinch))
                .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
                .on_mouse_down(MouseButton::Middle, cx.listener(Self::handle_mouse_down))
                .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
                .on_mouse_up(MouseButton::Middle, cx.listener(Self::handle_mouse_up))
                .on_mouse_move(cx.listener(Self::handle_mouse_move))
                .child(ImageContentElement::new(cx.entity()))
                .into_any_element(),
        };
        let source_toggle = self.is_svg(cx).then(|| {
            let focus_handle = self.focus_handle.clone();
            let title = if self.source.is_some() { "Show Image" } else { "Show Source" };
            h_flex()
                .h_8()
                .px(rems_from_px(3_f32))
                .rounded_full()
                .border_1()
                .border_color(colors.border_disabled)
                .bg(colors.editor_background)
                .shadow_md()
                .occlude()
                .child(
                    IconButton::new("toggle-source", icons::CODE)
                        .rounded_full()
                        .toggle_state(self.source.is_some())
                        .tooltip(Tooltip::for_action_title_in(title, &ToggleSource, &focus_handle))
                        .on_click(move |_, window, cx| focus_handle.dispatch_action(&ToggleSource, window, cx)),
                )
        });

        div()
            .track_focus(&self.focus_handle)
            .key_context("ImageViewer")
            .action_table(&cx.entity(), &IMAGE_VIEW_ACTIONS)
            .size_full()
            .relative()
            .bg(colors.editor_background)
            .child(content)
            .child(
                h_flex()
                    .absolute()
                    .top_2()
                    .right_2()
                    .gap_1()
                    .children(source_toggle)
                    .when(self.source.is_none(), |this| {
                        this.child(ZoomControls::new(self.focus_handle.clone(), self.zoom_level))
                    }),
            )
    }
}

impl ProjectItem for ImageView {
    type Item = ImageItem;

    fn for_project_item(
        project: Entity<Project>,
        _: Option<&Pane>,
        item: Entity<Self::Item>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self
    where
        Self: Sized,
    {
        Self::new(item, project, window, cx)
    }

    fn for_broken_project_item(
        abs_path: &Path,
        e: &Exception,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<InvalidItemView>
    where
        Self: Sized,
    {
        Some(InvalidItemView::new(abs_path, e, window, cx))
    }
}

fn is_svg_path(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
}

pub fn init(cx: &mut App) {
    workspace::register_project_item::<ImageView>(cx);
    workspace::register_serializable_item::<ImageView>(cx);
}

/// What `.ed/workspace.json` keeps for an image tab.
#[derive(serde::Serialize, serde::Deserialize)]
struct SerializedImageView {
    abs_path: PathBuf,
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use gpui::Hsla;
    use gpui::RenderImage;
    use gpui::SvgRenderer;
    use gpui::point;
    use gpui::px;
    use gpui::rgb;
    use gpui::size;
    use image::Frame;
    use image::RgbaImage;
    use theme::Appearance;
    use ui::ZoomControls;

    use super::Decoded;
    use super::clamped_zoom;
    use super::decode;
    use super::kept_background;
    use crate::image_item::ImageFormat;
    use crate::image_item::ImageMetadata;
    use crate::image_item::ImageSource;
    use crate::image_item::LoadedImage;

    fn svg(renderer: &SvgRenderer, width: u32, height: u32) -> Arc<LoadedImage> {
        let xml = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><rect width="{width}" height="{height}" fill="white"/></svg>"#
        );
        Arc::new(LoadedImage {
            source: ImageSource::Svg(Box::new(renderer.parse_svg(xml.as_bytes()).unwrap())),
            metadata: ImageMetadata { width, height, file_size: 0, colors: None, format: ImageFormat::Svg },
        })
    }

    #[test]
    fn background_is_kept_only_for_the_revision_it_was_decided_for() {
        let renderer = SvgRenderer::new();
        let (old, new) = (svg(&renderer, 4, 2), svg(&renderer, 2, 4));
        let decoded = Decoded {
            loaded: Arc::clone(&old),
            image: Arc::new(RenderImage::new(vec![Frame::new(RgbaImage::new(1, 1))])),
            background: Appearance::Dark,
        };
        assert_eq!(kept_background(Some(&decoded), &old), Some(Appearance::Dark));
        // A zoom during a reload must not carry the old drawing's background over to the new one.
        assert_eq!(kept_background(Some(&decoded), &new), None);
        assert_eq!(kept_background(None, &new), None);
    }

    #[test]
    fn decode_rasterizes_an_svg_at_the_scale_and_decides_its_background() {
        let renderer = SvgRenderer::new();
        let image = svg(&renderer, 4, 2);
        let (pixels, background) = decode(&image, 2., None, &renderer).unwrap();
        let smooth = gpui::SMOOTH_SVG_SCALE_FACTOR as i32;
        assert_eq!(pixels.size(0), size((16 * smooth / 2).into(), (8 * smooth / 2).into()));
        // White reads best on the dark background, unless one was already decided.
        assert_eq!(background, Appearance::Dark);
        assert_eq!(decode(&image, 1., Some(Appearance::Light), &renderer).unwrap().1, Appearance::Light);
    }

    #[test]
    fn decode_reads_a_raster_image_with_its_known_format() {
        let mut png = Vec::new();
        image::DynamicImage::new_rgb8(5, 7)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let loaded = |format| LoadedImage {
            source: ImageSource::Raster { bytes: png.clone(), format },
            metadata: ImageMetadata {
                width: 5,
                height: 7,
                file_size: 0,
                colors: None,
                format: ImageFormat::Raster(format),
            },
        };
        let renderer = SvgRenderer::new();
        let (pixels, _) = decode(&loaded(image::ImageFormat::Png), 3., None, &renderer).unwrap();
        assert_eq!(pixels.size(0), size(5.into(), 7.into()));
        decode(&loaded(image::ImageFormat::Gif), 1., None, &renderer).unwrap_err();
    }
    use super::contrasting_background;
    use super::is_svg_path;
    use super::svg_raster_scale;
    use super::zoomed_pan;

    #[test]
    fn svg_paths_are_told_by_extension_in_any_case() {
        assert!(is_svg_path(Path::new("icons/a.svg")));
        assert!(is_svg_path(Path::new("A.SVG")));
        assert!(!is_svg_path(Path::new("a.png")));
        assert!(!is_svg_path(Path::new("svg")));
    }

    #[test]
    fn svg_raster_detail_follows_zoom_in_steps_and_limits_large_drawings() {
        assert_eq!(svg_raster_scale((16, 24), 1.), 1.);
        assert_eq!(svg_raster_scale((16, 24), 5.), 8.);
        assert_eq!(svg_raster_scale((16, 24), 16.), 16.);
        assert_eq!(svg_raster_scale((1024, 400), 16.), 2.);
        assert_eq!(svg_raster_scale((4096, 400), 0.2), 0.25);
        assert_eq!(svg_raster_scale((1, 10), 0.25), 1.);
    }

    #[test]
    fn background_is_the_one_the_image_contrasts_with_more() {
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

    #[test]
    fn zoom_stays_within_the_limits() {
        assert_eq!(clamped_zoom(1., 0.01), 0.1);
        assert_eq!(clamped_zoom(1., 100.), 16.);
        assert_eq!(clamped_zoom(1., 1.5), 1.5);
    }

    #[test]
    fn zooming_out_an_image_fitted_below_the_minimum_keeps_its_scale_and_pan() {
        let zoom = clamped_zoom(0.05, 0.04);
        assert_eq!(zoom, 0.05);
        let pan = point(px(12.), px(-7.));
        assert_eq!(zoomed_pan(pan, point(px(100.), px(40.)), zoom / 0.05), pan);
        assert_eq!(clamped_zoom(0.05, 0.06), 0.06);
        assert_eq!(ZoomControls::next_zoom_in(0.05), Some(0.1));
    }

    #[test]
    fn zooming_keeps_the_point_under_the_cursor_in_place() {
        let pan = zoomed_pan(point(px(10.), px(0.)), point(px(110.), px(50.)), 2.);
        assert_eq!(pan, point(px(-90.), px(-50.)));
    }
}
