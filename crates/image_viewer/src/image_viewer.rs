use std::mem;
use std::path::PathBuf;

use exception::Exception;
use exception::exception;
use git::status::FileStatus;
use workspace::item::ItemBufferKind;
use workspace::item::ItemEvent;
mod image_info;
mod image_item;

use std::path::Path;
use std::sync::Arc;

use actions::DecreaseBufferFontSize;
use actions::FitToView;
use actions::IncreaseBufferFontSize;
use actions::ResetBufferFontSize;
use actions::editor::RevealInFileManager;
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
use gpui::ScrollDelta;
use gpui::ScrollWheelEvent;
use gpui::SharedString;
use gpui::Style;
use gpui::Styled as _;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use gpui::checkerboard;
use gpui::div;
use gpui::img;
use gpui::point;
use gpui::px;
use gpui::relative;
use gpui::size;
use language::File as _;
use path::PathExt as _;
use project::Project;
use project::ProjectPath;
use ui::Icon;
use ui::Label;
use ui::LabelCommon;
use ui::ZoomControls;
use workspace::Pane;
use workspace::Workspace;
use workspace::invalid_item_view::InvalidItemView;
use workspace::item::Item;
use workspace::item::ProjectItem;
use workspace::item::SerializableItem;
use workspace::item::TabContentParams;

pub use crate::image_info::ImageInfo;
use crate::image_item::ImageItem;
use crate::image_item::ImageItemEvent;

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
    image_size: (u32, u32),
    /// Id of the file bytes last handed to the decoder.
    decoded_source: Option<u64>,
    decode_task: Task<()>,
    /// Stays on screen while a reloaded file decodes; `None` until the first decode and after a failed one.
    render_image: Option<Arc<RenderImage>>,
}

impl ImageView {
    const fn is_dragging(&self) -> bool {
        self.last_mouse_position.is_some()
    }

    /// Decodes off the main thread, since a user's file can be large or broken.
    fn decode_if_changed(&mut self, image: &Arc<gpui::Image>, cx: &Context<Self>) {
        if self.decoded_source == Some(image.id()) {
            return;
        }
        self.decoded_source = Some(image.id());
        let image = Arc::clone(image);
        let svg_renderer = cx.svg_renderer();
        let decode = cx.background_spawn(async move { image.to_render_image(&svg_renderer) });
        self.decode_task = cx.spawn(async move |this, cx| {
            let result = decode.await;
            this.update(cx, |this, cx| {
                let render_image = match result {
                    Ok(render_image) => Some(render_image),
                    Err(error) => {
                        log::error!("{error:#}");
                        None
                    }
                };
                if let Some(previous) = mem::replace(&mut this.render_image, render_image) {
                    cx.drop_image(previous, None);
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn new(image_item: Entity<ImageItem>, project: Entity<Project>, window: &Window, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&image_item, Self::on_image_event).detach();
        cx.on_release_in(window, |this, window, cx| {
            if let Some(image) = this.render_image.take() {
                cx.drop_image(image, Some(window));
            }
        })
        .detach();

        let metadata = image_item.read(cx).image_metadata;
        let image_size = (metadata.width, metadata.height);

        let image = Arc::clone(&image_item.read(cx).image);
        let mut this = Self {
            image_item,
            project,
            focus_handle: cx.focus_handle(),
            zoom_level: 1.0,
            pan_offset: Point::default(),
            last_mouse_position: None,
            container_bounds: None,
            image_size,
            decoded_source: None,
            decode_task: Task::ready(()),
            render_image: None,
        };
        // Start decoding before the first frame, so the view rarely shows up empty.
        this.decode_if_changed(&image, cx);
        this
    }

    fn on_image_event(&mut self, _: Entity<ImageItem>, _: &ImageItemEvent, cx: &mut Context<Self>) {
        let metadata = self.image_item.read(cx).image_metadata;
        self.image_size = (metadata.width, metadata.height);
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
        if let Some(bounds) = self.container_bounds {
            self.zoom_level = ImageView::compute_fit_to_view_zoom(bounds, self.image_size);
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
        let image_view = self.image_view.read(cx);
        let image = Arc::clone(&image_view.image_item.read(cx).image);

        let first_layout = image_view.container_bounds.is_none();

        let initial_zoom_level =
            first_layout.then(|| ImageView::compute_fit_to_view_zoom(bounds, image_view.image_size));

        let zoom_level = initial_zoom_level.unwrap_or(image_view.zoom_level);

        let pan_offset = image_view.pan_offset;
        let border_color = theme::theme().colors().border;

        let is_dragging = image_view.is_dragging();

        let (width, height) = image_view.image_size;
        let scaled_width = px(width as f32 * zoom_level);
        let scaled_height = px(height as f32 * zoom_level);
        let left = bounds.size.width / 2.0 - (scaled_width / 2.0) + pan_offset.x;
        let top = bounds.size.height / 2.0 - (scaled_height / 2.0) + pan_offset.y;

        let render_image = self.image_view.update(cx, |this, cx| {
            this.decode_if_changed(&image, cx);
            this.container_bounds = Some(bounds);
            if let Some(initial_zoom_level) = initial_zoom_level {
                this.zoom_level = initial_zoom_level;
            }
            this.render_image.clone()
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
                            .child(div().size_full().bg(checkerboard(
                                theme::theme().colors().panel_background,
                                BASE_SQUARE_SIZE * zoom_level,
                            )))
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
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

static IMAGE_VIEW_ACTIONS: std::sync::LazyLock<gpui::ActionTable<ImageView>> = std::sync::LazyLock::new(|| {
    let mut t = gpui::ActionTable::<ImageView>::default();
    t.add(ImageView::zoom_in);
    t.add(ImageView::zoom_out);
    t.add(ImageView::reset_zoom);
    t.add(ImageView::fit_to_view);
    t.add(ImageView::reveal_in_file_manager);
    t
});

impl Render for ImageView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let controls = ZoomControls::new(self.focus_handle.clone(), self.zoom_level);

        div()
            .track_focus(&self.focus_handle(cx))
            .key_context("ImageViewer")
            .action_table(&cx.entity(), &IMAGE_VIEW_ACTIONS)
            .size_full()
            .relative()
            .bg(theme::theme().colors().editor_background)
            .child({
                div()
                    .id("image-container")
                    .size_full()
                    .overflow_hidden()
                    .cursor(if self.is_dragging() {
                        gpui::CursorStyle::ClosedHand
                    } else {
                        gpui::CursorStyle::OpenHand
                    })
                    .on_scroll_wheel(cx.listener(Self::handle_scroll_wheel))
                    .on_pinch(cx.listener(Self::handle_pinch))
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::handle_mouse_down))
                    .on_mouse_down(MouseButton::Middle, cx.listener(Self::handle_mouse_down))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::handle_mouse_up))
                    .on_mouse_up(MouseButton::Middle, cx.listener(Self::handle_mouse_up))
                    .on_mouse_move(cx.listener(Self::handle_mouse_move))
                    .child(ImageContentElement::new(cx.entity()))
            })
            .child(controls)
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
    use gpui::point;
    use gpui::px;
    use ui::ZoomControls;

    use super::clamped_zoom;
    use super::zoomed_pan;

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
