use std::mem;
use std::path::PathBuf;

use actions::menu;
use exception::Exception;
use exception::exception;
use git::status::FileStatus;
use workspace::item::ItemBufferKind;
use workspace::item::ItemEvent;
mod image_info;

use std::path::Path;
use std::sync::Arc;

use actions::editor::RevealInFileManager;
use editor::Editor;
use editor::EditorEvent;
use editor::actions::SelectAll;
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
use gpui::StatefulInteractiveElement as _;
use gpui::Style;
use gpui::Styled as _;
use gpui::Subscription;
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
use path::PathExt as _;
use project::ImageItem;
use project::Project;
use project::ProjectPath;
use project::image_store::ImageItemEvent;
use ui::ButtonCommon as _;
use ui::Clickable as _;
use ui::Icon;
use ui::IconButton;
use ui::IconSize;
use ui::Label;
use ui::LabelCommon;
use ui::LabelSize;
use ui::TextSize;
use ui::Tooltip;
use ui::h_flex;
use workspace::Pane;
use workspace::ToolbarItemEvent;
use workspace::ToolbarItemLocation;
use workspace::ToolbarItemView;
use workspace::Workspace;
use workspace::invalid_item_view::InvalidItemView;
use workspace::item::Item;
use workspace::item::ItemHandle;
use workspace::item::ProjectItem;
use workspace::item::SerializableItem;
use workspace::item::TabContentParams;

pub use crate::image_info::ImageInfo;

actions!(
    image_viewer,
    [
        /// Zoom in the image.
        pub ZoomIn,
        /// Zoom out the image.
        pub ZoomOut,
        /// Reset zoom to 100%.
        pub ResetZoom,
        /// Fit the image to view.
        pub FitToView,
        /// Zoom to actual size (100%).
        pub(crate) ZoomToActualSize
    ]
);

const MIN_ZOOM: f32 = 0.1;
const MAX_ZOOM: f32 = 20.0;
const ZOOM_STEP: f32 = 1.1;
const SCROLL_LINE_MULTIPLIER: f32 = 20.0;
const BASE_SQUARE_SIZE: f32 = 32.0;
const ZOOM_EDITOR_MIN_DIGITS: usize = 3; // Reserve room for common values like 100%.
const ZOOM_EDITOR_MAX_DIGITS: usize = 4; // MAX_ZOOM is 2000%.
const ZOOM_EDITOR_APPROX_CHAR_WIDTH: f32 = 8.0; // Approximate width of one small UI digit.
const ZOOM_EDITOR_HORIZONTAL_PADDING: f32 = 12.0; // Extra room for cursor and editor edge padding.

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

    fn on_image_event(&mut self, _: Entity<ImageItem>, event: &ImageItemEvent, cx: &mut Context<Self>) {
        match event {
            ImageItemEvent::FileHandleChanged | ImageItemEvent::Reloaded => {
                let metadata = self.image_item.read(cx).image_metadata;
                self.image_size = (metadata.width, metadata.height);
                cx.emit(ImageViewEvent::TitleChanged);
                cx.notify();
            }
            ImageItemEvent::ReloadNeeded => {}
        }
    }

    fn zoom_in(&mut self, _: &ZoomIn, _window: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(self.zoom_level * ZOOM_STEP, None, cx);
    }

    fn zoom_out(&mut self, _: &ZoomOut, _window: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(self.zoom_level / ZOOM_STEP, None, cx);
    }

    fn reset_zoom(&mut self, _: &ResetZoom, _window: &mut Window, cx: &mut Context<Self>) {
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

    fn zoom_to_actual_size(&mut self, _: &ZoomToActualSize, _window: &mut Window, cx: &mut Context<Self>) {
        self.zoom_level = 1.0;
        self.pan_offset = Point::default();
        cx.notify();
    }

    fn reveal_in_file_manager(&mut self, _: &RevealInFileManager, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self.image_item.read(cx).abs_path(cx) {
            self.project.update(cx, |project, cx| project.reveal_path(&path, cx));
        }
    }

    fn set_zoom(&mut self, new_zoom: f32, zoom_center: Option<Point<Pixels>>, cx: &mut Context<Self>) {
        let old_zoom = self.zoom_level;
        self.zoom_level = new_zoom.clamp(MIN_ZOOM, MAX_ZOOM);

        if let Some((center, bounds)) = zoom_center.zip(self.container_bounds) {
            let relative_center = point(
                center.x - bounds.origin.x - bounds.size.width / 2.0,
                center.y - bounds.origin.y - bounds.size.height / 2.0,
            );

            let mouse_offset_from_image = relative_center - self.pan_offset;

            let zoom_ratio = self.zoom_level / old_zoom;

            self.pan_offset += mouse_offset_from_image * (1.0 - zoom_ratio);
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
        let abs_path = self.image_item.read(cx).abs_path(cx)?;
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
        let path = self.image_item.read(cx).abs_path(cx)?;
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

            let image_item = project.update(cx, |project, cx| project.open_image(project_path, cx)).await?;

            cx.update(|window, cx| Ok(cx.new(|cx| ImageView::new(image_item, project, window, cx))))?
        })
    }

    fn serialize(&self, _workspace: &Workspace, cx: &App) -> Option<serde_json::Value> {
        let abs_path = self.image_item.read(cx).abs_path(cx)?;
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
    t.add(ImageView::zoom_to_actual_size);
    t.add(ImageView::reveal_in_file_manager);
    t
});

impl Render for ImageView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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

pub struct ImageViewToolbarControls {
    image_view: Option<WeakEntity<ImageView>>,
    subscription: Option<Subscription>,
    zoom_editor: Option<Entity<Editor>>,
    zoom_subscription: Option<Subscription>,
}

impl ImageViewToolbarControls {
    pub const fn new() -> Self {
        Self { image_view: None, subscription: None, zoom_editor: None, zoom_subscription: None }
    }

    fn start_editing_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(image_view) = self.image_view.as_ref().and_then(WeakEntity::upgrade) else {
            return;
        };
        let zoom_level = image_view.read(cx).zoom_level;
        let zoom_percentage = (zoom_level * 100.0).round() as i32;

        let editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_text(zoom_percentage.to_string(), window, cx);
            editor.set_text_style_refinement(gpui::TextStyleRefinement {
                color: Some(theme::theme().colors().text),
                text_align: Some(gpui::TextAlign::Center),
                font_size: Some(TextSize::Small.rems(cx).into()),
                ..Default::default()
            });
            editor.select_all(&SelectAll, window, cx);
            editor
        });

        let subscription = cx.subscribe_in(&editor, window, {
            move |this, editor, event, window, cx| match event {
                EditorEvent::Blurred => this.commit_edit(cx),
                EditorEvent::Edited { .. } => {
                    let text = editor.read(cx).text(cx);
                    let sanitized =
                        text.chars().filter(char::is_ascii_digit).take(ZOOM_EDITOR_MAX_DIGITS).collect::<String>();
                    if sanitized != text {
                        editor.update(cx, |editor, cx| editor.set_text(sanitized, window, cx));
                    }
                    cx.notify();
                }
                // lint: expect(wildcard_match) only some variants matter here
                _ => {}
            }
        });

        editor.focus_handle(cx).focus(window, cx);

        self.zoom_editor = Some(editor);
        self.zoom_subscription = Some(subscription);

        cx.notify();
    }

    fn commit_edit(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.zoom_editor.as_ref() else {
            self.cancel_edit(cx);
            return;
        };

        let input = editor.read(cx).text(cx);
        let parsed = input.trim().parse::<u32>().ok().filter(|parsed| *parsed > 0);

        let Some(parsed) = parsed else {
            self.cancel_edit(cx);
            return;
        };

        self.zoom_subscription = None;
        self.zoom_editor = None;

        let new_zoom = (parsed as f32 / 100.0).clamp(MIN_ZOOM, MAX_ZOOM);
        if let Some(image_view) = self.image_view.as_ref().and_then(WeakEntity::upgrade) {
            image_view.update(cx, |this, cx| {
                this.set_zoom(new_zoom, None, cx);
            });
        }

        cx.notify();
    }

    fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        self.zoom_editor = None;
        self.zoom_subscription = None;
        cx.notify();
    }
}

impl Default for ImageViewToolbarControls {
    fn default() -> Self {
        Self::new()
    }
}

static IMAGE_VIEW_TOOLBAR_CONTROLS_ACTIONS: std::sync::LazyLock<gpui::ActionTable<ImageViewToolbarControls>> =
    std::sync::LazyLock::new(|| {
        let mut t = gpui::ActionTable::<ImageViewToolbarControls>::default();
        t.add(|_, _: &menu::Confirm, window, cx| window.blur(cx));
        t.add(|this, _: &menu::Cancel, _, cx| this.cancel_edit(cx));
        t
    });

impl Render for ImageViewToolbarControls {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(image_view) = self.image_view.as_ref().and_then(WeakEntity::upgrade) else {
            return div().into_any_element();
        };

        h_flex()
            .gap_1()
            .child(
                IconButton::new("zoom-out", icons::DASH)
                    .icon_size(IconSize::Small)
                    .tooltip(|_window, cx| Tooltip::for_action("Zoom Out", &ZoomOut, cx))
                    .on_click({
                        let image_view = image_view.downgrade();
                        move |_, window, cx| {
                            if let Some(view) = image_view.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.zoom_out(&ZoomOut, window, cx);
                                });
                            }
                        }
                    }),
            )
            .child(if let Some(editor) = self.zoom_editor.as_ref() {
                // Grow with input, defaulting to 3-digit zoom.
                let editor_width =
                    px((editor.read(cx).text(cx).chars().count().clamp(ZOOM_EDITOR_MIN_DIGITS, ZOOM_EDITOR_MAX_DIGITS)
                        as f32
                        * ZOOM_EDITOR_APPROX_CHAR_WIDTH)
                        + ZOOM_EDITOR_HORIZONTAL_PADDING);

                h_flex()
                    .w(editor_width)
                    .capture_key_down(|event, _window, cx| {
                        if event.keystroke.modifiers.control || event.keystroke.modifiers.platform {
                            return;
                        }

                        // Only allow digits to be entered
                        if let Some(text) = event.keystroke.key_char.as_deref()
                            && !text.chars().all(|ch| ch.is_ascii_digit())
                        {
                            cx.stop_propagation();
                        }
                    })
                    .child(editor.clone())
                    .action_table(&cx.entity(), &IMAGE_VIEW_TOOLBAR_CONTROLS_ACTIONS)
                    .into_any_element()
            } else {
                let zoom_level = image_view.read(cx).zoom_level;
                let zoom_percentage = format!("{}%", (zoom_level * 100.0).round() as i32);
                h_flex()
                    .px_1()
                    .cursor_pointer()
                    .child(Label::new(zoom_percentage).size(LabelSize::Small))
                    .id("zoom-label")
                    .tooltip(|_window, cx| Tooltip::with_meta("Edit Zoom", None, "Right-click to reset to 100%.", cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.start_editing_zoom(window, cx);
                    }))
                    .on_mouse_down(MouseButton::Right, {
                        let image_view = image_view.downgrade();
                        move |_, window, cx| {
                            if let Some(view) = image_view.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.reset_zoom(&ResetZoom, window, cx);
                                });
                            }
                        }
                    })
                    .into_any_element()
            })
            .child(
                IconButton::new("zoom-in", icons::PLUS)
                    .icon_size(IconSize::Small)
                    .tooltip(|_, cx| Tooltip::for_action("Zoom In", &ZoomIn, cx))
                    .on_click({
                        let image_view = image_view.downgrade();
                        move |_, window, cx| {
                            if let Some(view) = image_view.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.zoom_in(&ZoomIn, window, cx);
                                });
                            }
                        }
                    }),
            )
            .child(
                IconButton::new("fit-to-view", icons::MAXIMIZE)
                    .icon_size(IconSize::Small)
                    .tooltip(|_window, cx| Tooltip::for_action("Fit to View", &FitToView, cx))
                    .on_click({
                        let image_view = image_view.downgrade();
                        move |_, window, cx| {
                            if let Some(view) = image_view.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.fit_to_view(&FitToView, window, cx);
                                });
                            }
                        }
                    }),
            )
            .into_any_element()
    }
}

impl EventEmitter<ToolbarItemEvent> for ImageViewToolbarControls {}

impl ToolbarItemView for ImageViewToolbarControls {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ToolbarItemLocation {
        self.image_view = None;
        self.subscription = None;
        self.zoom_editor = None;
        self.zoom_subscription = None;

        if let Some(item) = active_pane_item.and_then(<dyn ItemHandle>::downcast::<ImageView>) {
            self.subscription = Some(cx.observe(&item, |_, _, cx| {
                cx.notify();
            }));
            self.image_view = Some(item.downgrade());
            cx.notify();
            return ToolbarItemLocation::PrimaryRight;
        }

        ToolbarItemLocation::Hidden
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
