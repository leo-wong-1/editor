//! Div, the central container element (like HTML `<div>`), combines [`Interactivity`] (DOM-like events) and
//! [`StyleRefinement`] (Tailwind-like styling), which custom elements can reuse.

use std::any::Any;
use std::any::TypeId;
use std::cell::Cell;
use std::cell::RefCell;
use std::fmt;
use std::fmt::Debug;
use std::marker::PhantomData;
use std::mem;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use refineable::Refineable as _;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::ActionTable;
use crate::AnyDrag;
use crate::AnyElement;
use crate::AnyTooltip;
use crate::AnyView;
use crate::App;
use crate::Bounds;
use crate::ClickEvent;
use crate::DispatchActionTable;
use crate::DispatchPhase;
use crate::Display;
use crate::Element;
use crate::ElementId;
use crate::Entity;
use crate::EntityId;
use crate::FocusHandle;
use crate::Global;
use crate::GlobalElementId;
use crate::Hitbox;
use crate::HitboxBehavior;
use crate::HitboxId;
use crate::IntoElement;
use crate::IsZero as _;
use crate::KeyContext;
use crate::KeyDownEvent;
use crate::KeyUpEvent;
use crate::KeyboardButton;
use crate::KeyboardClickEvent;
use crate::LayoutId;
use crate::ModifiersChangedEvent;
use crate::MouseButton;
use crate::MouseClickEvent;
use crate::MouseDownEvent;
use crate::MouseExitEvent;
use crate::MouseMoveEvent;
use crate::MousePressureEvent;
use crate::MouseUpEvent;
use crate::OngoingScroll;
use crate::Overflow;
use crate::ParentElement;
use crate::PinchEvent;
use crate::Pixels;
use crate::Point;
use crate::Render;
use crate::ScrollWheelEvent;
use crate::SharedString;
use crate::Size;
use crate::Style;
use crate::StyleRefinement;
use crate::Styled;
use crate::Task;
use crate::TooltipId;
use crate::Visibility;
use crate::Window;
use crate::WindowControlArea;
use crate::point;
use crate::px;
use crate::size;

const DRAG_THRESHOLD: f64 = 2.;
const DEFAULT_TOOLTIP_SHOW_DELAY: Duration = Duration::from_millis(500);
const HOVERABLE_TOOLTIP_HIDE_DELAY: Duration = Duration::from_millis(500);

/// The styling information for a given group.
pub(crate) struct GroupStyle {
    /// The identifier for this group.
    group: SharedString,

    /// The specific style refinement that this group would apply
    /// to its children.
    style: Box<StyleRefinement>,
}

/// An event for when a drag is moving over this element, with the given state type.
pub struct DragMoveEvent<T> {
    /// The mouse move event that triggered this drag move event.
    pub event: MouseMoveEvent,

    /// The bounds of this element.
    pub bounds: Bounds<Pixels>,
    drag: PhantomData<T>,
    dragged_item: Arc<dyn Any>,
}

impl<T: 'static> DragMoveEvent<T> {
    /// Returns the drag state for this event.
    pub fn drag<'b>(&self, cx: &'b App) -> &'b T {
        cx.active_drag
            .as_ref()
            .and_then(|drag| drag.value.downcast_ref::<T>())
            .expect("DragMoveEvent is only valid when the stored active drag is of the same type.")
    }

    /// An item that is about to be dropped.
    pub fn dragged_item(&self) -> &dyn Any {
        self.dragged_item.as_ref()
    }
}

impl Interactivity {
    pub fn on_mouse_down(
        &mut self,
        button: MouseButton,
        listener: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) {
        self.mouse_down_listeners.push(Box::new(move |event, phase, hitbox, window, cx| {
            if phase == DispatchPhase::Bubble && event.button == button && hitbox.is_hovered(window) {
                (listener)(event, window, cx);
            }
        }));
    }

    fn capture_any_mouse_down(&mut self, listener: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static) {
        self.mouse_down_listeners.push(Box::new(move |event, phase, hitbox, window, cx| {
            if phase == DispatchPhase::Capture && hitbox.is_hovered(window) {
                (listener)(event, window, cx);
            }
        }));
    }

    pub fn on_mouse_up(
        &mut self,
        button: MouseButton,
        listener: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
    ) {
        self.mouse_up_listeners.push(Box::new(move |event, phase, hitbox, window, cx| {
            if phase == DispatchPhase::Bubble && event.button == button && hitbox.is_hovered(window) {
                (listener)(event, window, cx);
            }
        }));
    }

    fn capture_any_mouse_up(&mut self, listener: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static) {
        self.mouse_up_listeners.push(Box::new(move |event, phase, hitbox, window, cx| {
            if phase == DispatchPhase::Capture && hitbox.is_hovered(window) {
                (listener)(event, window, cx);
            }
        }));
    }

    /// Fires during the capture phase for mouse downs outside this element's bounds.
    fn on_mouse_down_out(&mut self, listener: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static) {
        self.mouse_down_listeners.push(Box::new(move |event, phase, hitbox, window, cx| {
            if phase == DispatchPhase::Capture && !hitbox.contains(&window.mouse_position()) {
                (listener)(event, window, cx);
            }
        }));
    }

    fn on_mouse_move(&mut self, listener: impl Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static) {
        self.mouse_move_listeners.push(Box::new(move |event, phase, hitbox, window, cx| {
            if phase == DispatchPhase::Bubble && hitbox.is_hovered(window) {
                (listener)(event, window, cx);
            }
        }));
    }

    fn on_mouse_exit(&mut self, listener: impl Fn(&MouseExitEvent, &mut Window, &mut App) + 'static) {
        self.mouse_exit_listeners.push(Box::new(move |event, phase, hitbox, window, cx| {
            if phase == DispatchPhase::Bubble && hitbox.is_hovered(window) {
                (listener)(event, window, cx);
            }
        }));
    }

    /// Fires for every move, inside or outside this element, while a drag started on it is active; for
    /// non drag-and-drop interactions like resizing.
    fn on_drag_move<T>(&mut self, listener: impl Fn(&DragMoveEvent<T>, &mut Window, &mut App) + 'static)
    where
        T: 'static,
    {
        self.mouse_move_listeners.push(Box::new(move |event, phase, hitbox, window, cx| {
            if phase == DispatchPhase::Capture
                && let Some(drag) = &cx.active_drag
                && drag.value.as_ref().type_id() == TypeId::of::<T>()
            {
                (listener)(
                    &DragMoveEvent {
                        event: event.clone(),
                        bounds: hitbox.bounds,
                        drag: PhantomData,
                        dragged_item: Arc::clone(&drag.value),
                    },
                    window,
                    cx,
                );
            }
        }));
    }

    pub fn on_scroll_wheel(&mut self, listener: impl Fn(&ScrollWheelEvent, &mut Window, &mut App) + 'static) {
        self.scroll_wheel_listeners.push(Box::new(move |event, phase, hitbox, window, cx| {
            if phase == DispatchPhase::Bubble && hitbox.should_handle_scroll(window) {
                (listener)(event, window, cx);
            }
        }));
    }

    fn on_pinch(&mut self, listener: impl Fn(&PinchEvent, &mut Window, &mut App) + 'static) {
        self.pinch_listeners.push(Box::new(move |event, phase, hitbox, window, cx| {
            if phase == DispatchPhase::Bubble && hitbox.is_hovered(window) {
                (listener)(event, window, cx);
            }
        }));
    }

    /// Attach `table`, with `entity` as the view its handlers run on.
    /// The imperative API equivalent to [`InteractiveElement::action_table`].
    fn action_table<V: 'static>(&mut self, entity: &Entity<V>, table: &'static ActionTable<V>) {
        self.action_tables.push(DispatchActionTable::new(entity, table));
    }

    fn on_key_down(&mut self, listener: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static) {
        self.key_down_listeners.push(Box::new(move |event, phase, window, cx| {
            if phase == DispatchPhase::Bubble {
                (listener)(event, window, cx);
            }
        }));
    }

    fn on_modifiers_changed(&mut self, listener: impl Fn(&ModifiersChangedEvent, &mut Window, &mut App) + 'static) {
        self.modifiers_changed_listeners.push(Box::new(listener));
    }

    /// Fires whether or not the drag started on this element.
    fn on_drop<T: 'static>(&mut self, listener: impl Fn(&T, &mut Window, &mut App) + 'static) {
        self.drop_listeners.push((
            TypeId::of::<T>(),
            Box::new(move |dragged_value, window, cx| {
                listener(dragged_value.downcast_ref().expect("drop listeners are keyed by their type id"), window, cx);
            }),
        ));
    }

    /// Use the given predicate to determine whether or not a drop event should be dispatched to this element.
    /// The imperative API equivalent to [`InteractiveElement::can_drop`].
    fn can_drop(&mut self, predicate: impl Fn(&dyn Any, &mut Window, &mut App) -> bool + 'static) {
        self.can_drop_predicate = Some(Box::new(predicate));
    }

    #[inline(always)]
    fn on_click(&mut self, listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static)
    where
        Self: Sized,
    {
        self.click_listeners.push(Rc::new(listener));
    }

    fn on_aux_click(&mut self, listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static)
    where
        Self: Sized,
    {
        self.aux_click_listeners.push(Rc::new(listener));
    }

    /// Builds the view rendering the dragged value; also serves as 'on drag start' for [`Self::on_drag_move`].
    fn on_drag<T, W>(
        &mut self,
        value: T,
        constructor: impl Fn(&T, Point<Pixels>, &mut Window, &mut App) -> Entity<W> + 'static,
    ) where
        Self: Sized,
        T: 'static,
        W: 'static + Render,
    {
        self.drag_listener = Some(DragListener {
            value: Arc::new(value),
            render: Box::new(move |value, offset, window, cx| {
                constructor(value.downcast_ref().expect("drag value type matches"), offset, window, cx).into()
            }),
        });
    }

    /// Gets `true` on hover start and `false` on end, including layout changes under a stationary mouse.
    /// Keyboard input suppresses hover until the next mouse move or mouse down.
    fn on_hover(&mut self, listener: impl Fn(&bool, &mut Window, &mut App) + 'static)
    where
        Self: Sized,
    {
        self.hover_listener = Some(Box::new(listener));
    }

    /// Constructs a tooltip when the element is hovered or long-pressed.
    /// The imperative API equivalent to [`StatefulInteractiveElement::tooltip`].
    fn tooltip(&mut self, build_tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static)
    where
        Self: Sized,
    {
        self.tooltip_builder = Some(TooltipBuilder { build: Rc::new(build_tooltip), hoverable: false });
    }

    /// The tooltip itself is hoverable, so it stays while the mouse moves into it.
    fn hoverable_tooltip(&mut self, build_tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static)
    where
        Self: Sized,
    {
        self.tooltip_builder = Some(TooltipBuilder { build: Rc::new(build_tooltip), hoverable: true });
    }

    const fn tooltip_show_delay(&mut self, delay: Duration) {
        self.tooltip_show_delay = Some(delay);
    }

    /// Typically `block_mouse_except_scroll` should be preferred.
    const fn occlude_mouse(&mut self) {
        self.hitbox_behavior = HitboxBehavior::BlockMouse;
    }

    /// Set the bounds of this element as a window control area for the platform window.
    /// The imperative API equivalent to [`InteractiveElement::window_control_area`].
    const fn window_control_area(&mut self, area: WindowControlArea) {
        self.window_control = Some(area);
    }

    /// See [`Hitbox::is_hovered`] for details.
    const fn block_mouse_except_scroll(&mut self) {
        self.hitbox_behavior = HitboxBehavior::BlockMouseExceptScroll;
    }

    fn has_pinch_listeners(&self) -> bool {
        !self.pinch_listeners.is_empty()
    }

    /// Layout this element according to this interactivity state's configured styles.
    pub fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(Style, &mut Window, &mut App) -> LayoutId,
    ) -> LayoutId {
        window.with_optional_element_state::<InteractiveElementState, _>(global_id, |element_state, window| {
            let mut element_state = element_state.map(Option::unwrap_or_default);

            if let Some(element_state) = element_state.as_ref()
                && cx.has_active_drag()
            {
                if let Some(pending_mouse_down) = element_state.pending_mouse_down.as_ref() {
                    *pending_mouse_down.borrow_mut() = None;
                }
                if let Some(clicked_state) = element_state.clicked_state.as_ref() {
                    *clicked_state.borrow_mut() = ElementClickedState::default();
                }
            }

            // Use the explicit focus handle if tracked, else store a new one in element state, which lives as long
            // as frames contain an element with this id.
            if self.focusable
                && self.tracked_focus_handle.is_none()
                && let Some(element_state) = element_state.as_mut()
            {
                let mut handle =
                    element_state.focus_handle.get_or_insert_with(|| cx.focus_handle()).clone().tab_stop(self.tab_stop);

                if let Some(index) = self.tab_index {
                    handle = handle.tab_index(index);
                }

                self.tracked_focus_handle = Some(handle);
            }

            if let Some(scroll_handle) = self.tracked_scroll_handle.as_ref() {
                let scroll_handle_state = scroll_handle.0.borrow();
                self.scroll_offset = Some(Rc::clone(&scroll_handle_state.offset));
                self.ongoing_scroll = Some(Rc::clone(&scroll_handle_state.ongoing_scroll));
            } else if (self.base_style.overflow.x == Some(Overflow::Scroll)
                || self.base_style.overflow.y == Some(Overflow::Scroll))
                && let Some(element_state) = element_state.as_mut()
            {
                self.scroll_offset = Some(Rc::clone(element_state.scroll_offset.get_or_insert_with(Rc::default)));
                self.ongoing_scroll = Some(Rc::clone(
                    element_state.ongoing_scroll.get_or_insert_with(|| Rc::new(RefCell::new(OngoingScroll::default()))),
                ));
            }

            let style = self.compute_style_internal(None, element_state.as_mut(), window, cx);
            let layout_id = f(style, window, cx);
            (layout_id, element_state)
        })
    }

    /// Commit the bounds of this element according to this interactivity state's configured styles.
    pub fn prepaint<R>(
        &mut self,
        global_id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        content_size: Size<Pixels>,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&Style, Point<Pixels>, Option<Hitbox>, &mut Window, &mut App) -> R,
    ) -> R {
        self.content_size = content_size;

        if let Some(focus_handle) = self.tracked_focus_handle.as_ref() {
            window.set_focus_handle(focus_handle, cx);
        }

        window.with_optional_element_state::<InteractiveElementState, _>(global_id, |element_state, window| {
            let mut element_state = element_state.map(Option::unwrap_or_default);
            let style = self.compute_style_internal(None, element_state.as_mut(), window, cx);

            if let Some(element_state) = element_state.as_mut() {
                if let Some(clicked_state) = element_state.clicked_state.as_ref() {
                    let clicked_state = clicked_state.borrow();
                    self.active = Some(clicked_state.element);
                }
                if self.hover_style.is_some() || self.group_hover_style.is_some() {
                    element_state.hover_state.get_or_insert_with(Default::default);
                }
                if let Some(active_tooltip) = element_state.active_tooltip.as_ref() {
                    if self.tooltip_builder.is_some() {
                        self.tooltip_id = set_tooltip_on_window(active_tooltip, window);
                    } else {
                        // If there is no longer a tooltip builder, remove the active tooltip.
                        element_state.active_tooltip.take();
                    }
                }
            }

            window.with_text_style(style.text_style().cloned(), |window| {
                window.with_content_mask(style.overflow_mask(bounds, window.rem_size()), |window| {
                    let hitbox =
                        self.should_insert_hitbox(&style).then(|| window.insert_hitbox(bounds, self.hitbox_behavior));

                    // Window prepaint checks whether the active tooltip is still hovered after
                    // this, so it needs this frame's bounds, not those from when it was scheduled.
                    if self.tooltip_builder.is_some()
                        && let Some(hitbox) = hitbox.as_ref()
                        && let Some(element_state) = element_state.as_mut()
                    {
                        element_state
                            .tooltip_source_bounds
                            .get_or_insert_with(Default::default)
                            .set(hitbox.bounds.intersect(&hitbox.content_mask.bounds));
                    }

                    let scroll_offset = self.clamp_scroll_position(bounds, &style, window, cx);
                    // Prepaint carries the opacity too, so cached views under this div
                    // can key their reuse on the opacity they will be painted with.
                    let result = window
                        .with_element_opacity(style.opacity, |window| f(&style, scroll_offset, hitbox, window, cx));
                    (result, element_state)
                })
            })
        })
    }

    fn should_insert_hitbox(&self, style: &Style) -> bool {
        self.hitbox_behavior != HitboxBehavior::Normal
            || self.window_control.is_some()
            || style.mouse_cursor.is_some()
            || self.group.is_some()
            || self.scroll_offset.is_some()
            || self.tracked_focus_handle.is_some()
            || self.hover_style.is_some()
            || self.group_hover_style.is_some()
            || self.hover_listener.is_some()
            || !self.mouse_up_listeners.is_empty()
            || !self.mouse_pressure_listeners.is_empty()
            || !self.mouse_down_listeners.is_empty()
            || !self.mouse_move_listeners.is_empty()
            || !self.mouse_exit_listeners.is_empty()
            || !self.click_listeners.is_empty()
            || !self.aux_click_listeners.is_empty()
            || !self.scroll_wheel_listeners.is_empty()
            || self.has_pinch_listeners()
            || self.drag_listener.is_some()
            || !self.drop_listeners.is_empty()
            || !self.drag_over_styles.is_empty()
            || self.tooltip_builder.is_some()
    }

    fn clamp_scroll_position(
        &mut self,
        bounds: Bounds<Pixels>,
        style: &Style,
        window: &Window,
        _cx: &mut App,
    ) -> Point<Pixels> {
        fn round_to_two_decimals(pixels: Pixels) -> Pixels {
            const ROUNDING_FACTOR: f32 = 100.0;
            (pixels * ROUNDING_FACTOR).round() / ROUNDING_FACTOR
        }

        if let Some(scroll_offset) = self.scroll_offset.as_ref() {
            let scroll_to_bottom = self
                .tracked_scroll_handle
                .as_ref()
                .is_some_and(|scroll_handle| scroll_handle.begin_frame(style.overflow, bounds));
            let tracked_scroll_handle = self.tracked_scroll_handle.as_ref().map(|handle| handle.0.borrow_mut());

            let rem_size = window.rem_size();
            // Snap like Taffy did (`to_taffy`): unsnapped padding (e.g. py_1 at a fractional rem size) exceeds `bounds`
            // and makes the box scrollable by the sub-pixel difference.
            let padding = style.padding.to_pixels(bounds.size.into(), rem_size).map(|edge| window.pixel_snap(*edge));
            let padding_size = size(padding.left + padding.right, padding.top + padding.bottom);
            // Taffy's floats and ours differ after ~5 decimals, which can make a container scrollable by 0.00000x px,
            // so round the scroll max to 2 decimals.
            let padded_content_size = self.content_size + padding_size;
            let scroll_max =
                Point::from(padded_content_size - bounds.size).map(round_to_two_decimals).max(&Point::default());
            // Clamp scroll offset in case scroll max is smaller now (e.g., if children
            // were removed or the bounds became larger).
            let mut scroll_offset = scroll_offset.borrow_mut();

            scroll_offset.x = scroll_offset.x.clamp(-scroll_max.x, px(0.));
            if scroll_to_bottom {
                scroll_offset.y = -scroll_max.y;
            } else {
                scroll_offset.y = scroll_offset.y.clamp(-scroll_max.y, px(0.));
            }

            if let Some(mut scroll_handle_state) = tracked_scroll_handle {
                scroll_handle_state.max_offset = scroll_max;
            }

            let scroll_offset = *scroll_offset;
            self.scroll_max = scroll_max;
            scroll_offset
        } else {
            Point::default()
        }
    }

    /// `content_size` may exceed the bounds when scrollable; `f` gets the final computed style and scroll offset.
    pub fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        hitbox: Option<&Hitbox>,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&Style, &mut Window, &mut App),
    ) {
        self.hovered = hitbox.map(|hitbox| hitbox.is_hovered(window));
        window.with_optional_element_state::<InteractiveElementState, _>(global_id, |element_state, window| {
            let mut element_state = element_state.map(Option::unwrap_or_default);

            let style = self.compute_style_internal(hitbox, element_state.as_mut(), window, cx);

            self.paint_hover_group_handler(window, cx);

            if style.visibility == Visibility::Hidden {
                return ((), element_state);
            }

            if cx.ui_snapshots_enabled()
                && let Some(global_id) = global_id
                && (hitbox.is_some() || self.tracked_focus_handle.is_some())
            {
                window.record_ui_element(
                    global_id,
                    bounds,
                    !self.click_listeners.is_empty(),
                    self.tracked_focus_handle.as_ref(),
                );
            }

            let tab_group = if self.tab_group { self.tab_index } else { None };

            window.with_element_opacity(style.opacity, |window| {
                style.paint(bounds, window, cx, |window: &mut Window, cx: &mut App| {
                    window.with_text_style(style.text_style().cloned(), |window| {
                        window.with_content_mask(style.overflow_mask(bounds, window.rem_size()), |window| {
                            window.with_tab_group(tab_group, |window| {
                                // Register inside the tab group so `focus_next` from the container enters its own first
                                // item; outside it, containers sort ahead of every sibling group's items.
                                if let Some(focus_handle) = &self.tracked_focus_handle {
                                    window.next_frame.tab_stops.insert(focus_handle);
                                }
                                if let Some(hitbox) = hitbox {
                                    if let Some(drag) = cx.active_drag.as_ref() {
                                        if let Some(mouse_cursor) = drag.cursor_style {
                                            window.set_window_cursor_style(mouse_cursor);
                                        }
                                    } else if let Some(mouse_cursor) = style.mouse_cursor {
                                        window.set_cursor_style(mouse_cursor, hitbox);
                                    }

                                    if let Some(group) = self.group.clone() {
                                        GroupHitboxes::push(group, hitbox.id, cx);
                                    }

                                    if let Some(area) = self.window_control {
                                        window.insert_window_control_hitbox(area, hitbox.clone());
                                    }

                                    self.paint_mouse_listeners(hitbox, element_state.as_mut(), window, cx);
                                    self.paint_scroll_listener(hitbox, &style, window, cx);
                                }

                                self.paint_keyboard_listeners(window, cx);

                                f(&style, window, cx);

                                if hitbox.is_some()
                                    && let Some(group) = self.group.as_ref()
                                {
                                    GroupHitboxes::pop(group, cx);
                                }
                            });
                        });
                    });
                });
            });

            ((), element_state)
        });
    }

    fn paint_mouse_listeners(
        &mut self,
        hitbox: &Hitbox,
        element_state: Option<&mut InteractiveElementState>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let is_focused = self.tracked_focus_handle.as_ref().is_some_and(|handle| handle.is_focused(window));

        // Focus on mouse down; suppressed by `cx.prevent_default()`.
        if let Some(focus_handle) = self.tracked_focus_handle.clone() {
            let hitbox = hitbox.clone();
            window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && hitbox.is_hovered(window) && !window.default_prevented() {
                    window.focus(&focus_handle, cx);
                    // If there is a parent that is also focusable, prevent it
                    // from transferring focus because we already did so.
                    window.prevent_default();
                }
            });
        }

        for listener in self.mouse_down_listeners.drain(..) {
            let hitbox = hitbox.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                listener(event, phase, &hitbox, window, cx);
            });
        }

        for listener in self.mouse_up_listeners.drain(..) {
            let hitbox = hitbox.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                listener(event, phase, &hitbox, window, cx);
            });
        }

        for listener in self.mouse_pressure_listeners.drain(..) {
            let hitbox = hitbox.clone();
            window.on_mouse_event(move |event: &MousePressureEvent, phase, window, cx| {
                listener(event, phase, &hitbox, window, cx);
            });
        }

        for listener in self.mouse_move_listeners.drain(..) {
            let hitbox = hitbox.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                listener(event, phase, &hitbox, window, cx);
            });
        }

        for listener in self.mouse_exit_listeners.drain(..) {
            let hitbox = hitbox.clone();
            window.on_mouse_event(move |event: &MouseExitEvent, phase, window, cx| {
                listener(event, phase, &hitbox, window, cx);
            });
        }

        for listener in self.scroll_wheel_listeners.drain(..) {
            let hitbox = hitbox.clone();
            window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                listener(event, phase, &hitbox, window, cx);
            });
        }

        for listener in self.pinch_listeners.drain(..) {
            let hitbox = hitbox.clone();
            window.on_mouse_event(move |event: &PinchEvent, phase, window, cx| {
                listener(event, phase, &hitbox, window, cx);
            });
        }

        if self.hover_style.is_some()
            || self.base_style.mouse_cursor.is_some()
            || cx.active_drag.is_some() && !self.drag_over_styles.is_empty()
        {
            let hitbox = hitbox.clone();
            let hover_state = self
                .hover_style
                .as_ref()
                .and_then(|_| element_state.as_ref().and_then(|state| state.hover_state.as_ref()).cloned());
            let current_view = window.current_view();

            window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
                let hovered = hitbox.is_hovered(window);
                let was_hovered = hover_state.as_ref().is_some_and(|state| state.borrow().element);
                if phase == DispatchPhase::Capture
                    && hovered != was_hovered
                    && let Some(hover_state) = &hover_state
                {
                    hover_state.borrow_mut().element = hovered;
                    cx.notify(current_view);
                }
            });
        }

        if let Some(group_hover) = self.group_hover_style.as_ref()
            && let Some(group_hitbox_id) = GroupHitboxes::get(&group_hover.group, cx)
        {
            let hover_state = element_state.as_ref().and_then(|element| element.hover_state.as_ref()).cloned();
            let current_view = window.current_view();

            window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
                let group_hovered = group_hitbox_id.is_hovered(window);
                let was_group_hovered = hover_state.as_ref().is_some_and(|state| state.borrow().group);
                if phase == DispatchPhase::Capture
                    && group_hovered != was_group_hovered
                    && let Some(hover_state) = &hover_state
                {
                    hover_state.borrow_mut().group = group_hovered;
                    cx.notify(current_view);
                }
            });
        }

        let drag_cursor_style = self.base_style.as_ref().mouse_cursor;

        let mut drag_listener = mem::take(&mut self.drag_listener);
        let drop_listeners = mem::take(&mut self.drop_listeners);
        let click_listeners = mem::take(&mut self.click_listeners);
        let aux_click_listeners = mem::take(&mut self.aux_click_listeners);
        let can_drop_predicate = mem::take(&mut self.can_drop_predicate);

        if !drop_listeners.is_empty() {
            let hitbox = hitbox.clone();
            window.on_mouse_event({
                move |_: &MouseUpEvent, phase, window, cx| {
                    if let Some(drag) = &cx.active_drag
                        && phase == DispatchPhase::Bubble
                        && hitbox.is_hovered(window)
                    {
                        let drag_state_type = drag.value.as_ref().type_id();
                        for (drop_state_type, listener) in &drop_listeners {
                            if *drop_state_type != drag_state_type {
                                continue;
                            }
                            let drag = cx.active_drag.take().expect("checked for type drag state type above");

                            let can_drop = can_drop_predicate
                                .as_ref()
                                .is_none_or(|predicate| predicate(drag.value.as_ref(), window, cx));

                            if can_drop {
                                listener(drag.value.as_ref(), window, cx);
                                window.refresh();
                                cx.stop_propagation();
                            }
                        }
                    }
                }
            });
        }

        if let Some(element_state) = element_state {
            if !click_listeners.is_empty() || !aux_click_listeners.is_empty() || drag_listener.is_some() {
                let pending_mouse_down =
                    Rc::clone(element_state.pending_mouse_down.get_or_insert_with(Default::default));

                let pending_keyboard_down =
                    Rc::clone(element_state.pending_keyboard_down.get_or_insert_with(Default::default));

                let clicked_state = Rc::clone(element_state.clicked_state.get_or_insert_with(Default::default));

                window.on_mouse_event({
                    let pending_mouse_down = Rc::clone(&pending_mouse_down);
                    let hitbox = hitbox.clone();
                    let has_aux_click_listeners = !aux_click_listeners.is_empty();
                    move |event: &MouseDownEvent, phase, window, _cx| {
                        if phase == DispatchPhase::Bubble
                            && (event.button == MouseButton::Left || has_aux_click_listeners)
                            && hitbox.is_hovered(window)
                        {
                            *pending_mouse_down.borrow_mut() = Some(event.clone());
                            window.refresh();
                        }
                    }
                });

                window.on_mouse_event({
                    let pending_mouse_down = Rc::clone(&pending_mouse_down);
                    let hitbox = hitbox.clone();
                    move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Capture {
                            return;
                        }

                        let mut pending_mouse_down = pending_mouse_down.borrow_mut();
                        if let Some(mouse_down) = pending_mouse_down.clone()
                            && !cx.has_active_drag()
                            && (event.position - mouse_down.position).magnitude() > DRAG_THRESHOLD
                            && let Some(listener) = drag_listener.take()
                            && mouse_down.button == MouseButton::Left
                        {
                            *clicked_state.borrow_mut() = ElementClickedState::default();
                            let cursor_offset = event.position - hitbox.origin;
                            let drag = (listener.render)(listener.value.as_ref(), cursor_offset, window, cx);
                            cx.active_drag = Some(AnyDrag {
                                view: drag,
                                value: listener.value,
                                cursor_offset,
                                cursor_style: drag_cursor_style,
                            });
                            pending_mouse_down.take();
                            window.refresh();
                            cx.stop_propagation();
                        }
                    }
                });

                if is_focused {
                    // A matching key up clicks only if no other key event intervened and the focus generation is
                    // unchanged; storing the generation rather than the focus handle avoids an ABA problem.
                    window.on_key_event({
                        let pending_keyboard_down = Rc::clone(&pending_keyboard_down);
                        move |event: &KeyDownEvent, phase, window, _cx| {
                            if phase.bubble() && !window.default_prevented() {
                                let stroke = &event.keystroke;
                                let is_activation_key =
                                    (stroke.key.eq("enter") || stroke.key.eq("space")) && !stroke.modifiers.modified();
                                *pending_keyboard_down.borrow_mut() =
                                    is_activation_key.then_some(window.focus_generation);
                            }
                        }
                    });

                    // Press enter, space to trigger click, when the element is focused.
                    window.on_key_event({
                        let click_listeners = click_listeners.clone();
                        let hitbox = hitbox.clone();
                        move |event: &KeyUpEvent, phase, window, cx| {
                            if !phase.bubble() || window.default_prevented() {
                                return;
                            }
                            let stroke = &event.keystroke;
                            let keyboard_button = if stroke.key.eq("enter") {
                                Some(KeyboardButton::Enter)
                            } else if stroke.key.eq("space") {
                                Some(KeyboardButton::Space)
                            } else {
                                None
                            };

                            if keyboard_button.is_none() || stroke.modifiers.modified() {
                                // Any other key released mid-press isn't a clean activation.
                                *pending_keyboard_down.borrow_mut() = None;
                                return;
                            }
                            let pending = mem::take(&mut *pending_keyboard_down.borrow_mut());
                            if pending != Some(window.focus_generation) {
                                return;
                            }

                            let click_event = ClickEvent::Keyboard(KeyboardClickEvent { bounds: hitbox.bounds });

                            for listener in &click_listeners {
                                listener(&click_event, window, cx);
                            }
                        }
                    });
                }

                window.on_mouse_event({
                    let mut captured_mouse_down = None;
                    let hitbox = hitbox.clone();
                    move |event: &MouseUpEvent, phase, window, cx| match phase {
                        // Clear in capture so it happens even if another handler stops propagation.
                        DispatchPhase::Capture => {
                            let mut pending_mouse_down = pending_mouse_down.borrow_mut();
                            if pending_mouse_down.is_some() && hitbox.is_hovered(window) {
                                captured_mouse_down = pending_mouse_down.take();
                                window.refresh();
                            } else if pending_mouse_down.is_some() {
                                // Drop the press without clicking when not hovered, so elements that moved right after
                                // the click aren't dragged (zed#24600).
                                pending_mouse_down.take();
                                window.refresh();
                            }
                        }
                        // Fire click handlers during the bubble phase.
                        DispatchPhase::Bubble => {
                            let Some(mouse_down) = captured_mouse_down.take() else {
                                return;
                            };
                            let listeners = match mouse_down.button {
                                MouseButton::Left => &click_listeners,
                                MouseButton::Right | MouseButton::Middle | MouseButton::Navigate(_) => {
                                    &aux_click_listeners
                                }
                            };

                            let mouse_click =
                                ClickEvent::Mouse(MouseClickEvent { down: mouse_down, up: event.clone() });

                            for listener in listeners {
                                listener(&mouse_click, window, cx);
                            }
                        }
                    }
                });
            }

            if let Some(hover_listener) = self.hover_listener.take() {
                let was_hovered = Rc::clone(element_state.hover_listener_state.get_or_insert_with(Default::default));
                let has_mouse_down = Rc::clone(element_state.pending_mouse_down.get_or_insert_with(Default::default));
                let hover_listener = Rc::new(hover_listener);
                let hover_listener_state = Rc::clone(&was_hovered);
                let update_hover = move |is_hovered: bool, window: &mut Window, cx: &mut App| {
                    let mut was_hovered = hover_listener_state.borrow_mut();
                    if is_hovered != *was_hovered {
                        *was_hovered = is_hovered;
                        drop(was_hovered);
                        hover_listener(&is_hovered, window, cx);
                    }
                };

                if has_mouse_down.borrow().is_none() {
                    let is_hovered = !cx.has_active_drag() && hitbox.is_hovered(window);
                    if is_hovered != *was_hovered.borrow() {
                        let update_hover = update_hover.clone();
                        window.defer(cx, move |window, cx| {
                            update_hover(is_hovered, window, cx);
                        });
                    }
                }

                window.on_mouse_event({
                    let update_hover = update_hover.clone();
                    let hitbox = hitbox.clone();
                    move |_: &MouseMoveEvent, phase, window, cx| {
                        if phase == DispatchPhase::Bubble {
                            let is_hovered =
                                has_mouse_down.borrow().is_none() && !cx.has_active_drag() && hitbox.is_hovered(window);
                            update_hover(is_hovered, window, cx);
                        }
                    }
                });

                // The pointer can leave the window without a final MouseMove, so also
                // clear hover on MouseExited.
                window.on_mouse_event(move |_: &MouseExitEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble {
                        update_hover(false, window, cx);
                    }
                });
            }

            if let Some(tooltip_builder) = self.tooltip_builder.take() {
                let active_tooltip = Rc::clone(element_state.active_tooltip.get_or_insert_with(Default::default));
                let pending_mouse_down =
                    Rc::clone(element_state.pending_mouse_down.get_or_insert_with(Default::default));

                let tooltip_is_hoverable = tooltip_builder.hoverable;
                let build_tooltip = Rc::new(move |window: &mut Window, cx: &mut App| {
                    Some(((tooltip_builder.build)(window, cx), tooltip_is_hoverable))
                });
                // Use bounds instead of testing hitbox since this is called during prepaint. They
                // are updated every prepaint, so the check follows the element when it moves.
                let check_is_hovered_during_prepaint = Rc::new({
                    let pending_mouse_down = Rc::clone(&pending_mouse_down);
                    let source_bounds = element_state.tooltip_source_bounds.clone();
                    move |window: &Window| {
                        !window.last_input_was_keyboard()
                            && pending_mouse_down.borrow().is_none()
                            && source_bounds
                                .as_ref()
                                .is_some_and(|bounds| bounds.get().contains(&window.mouse_position()))
                    }
                });
                let check_is_hovered = Rc::new({
                    let hitbox = hitbox.clone();
                    move |window: &Window| pending_mouse_down.borrow().is_none() && hitbox.is_hovered(window)
                });
                register_tooltip_mouse_handlers(
                    &active_tooltip,
                    self.tooltip_id,
                    build_tooltip,
                    check_is_hovered,
                    check_is_hovered_during_prepaint,
                    self.tooltip_show_delay,
                    window,
                );
            }

            // We unconditionally bind both the mouse up and mouse down active state handlers
            // Because we might not get a chance to render a frame before the mouse up event arrives.
            let active_state = Rc::clone(element_state.clicked_state.get_or_insert_with(Default::default));

            {
                let active_state = Rc::clone(&active_state);
                window.on_mouse_event(move |_: &MouseUpEvent, phase, window, _cx| {
                    if phase == DispatchPhase::Capture && active_state.borrow().is_clicked() {
                        *active_state.borrow_mut() = ElementClickedState::default();
                        window.refresh();
                    }
                });
            }

            let active_group_hitbox =
                self.group_active_style.as_ref().and_then(|group_active| GroupHitboxes::get(&group_active.group, cx));
            let hitbox = hitbox.clone();
            window.on_mouse_event(move |_: &MouseDownEvent, phase, window, _cx| {
                if phase == DispatchPhase::Bubble && !window.default_prevented() {
                    let group_hovered =
                        active_group_hitbox.is_some_and(|group_hitbox_id| group_hitbox_id.is_hovered(window));
                    let element_hovered = hitbox.is_hovered(window);
                    if group_hovered || element_hovered {
                        *active_state.borrow_mut() =
                            ElementClickedState { group: group_hovered, element: element_hovered };
                        window.refresh();
                    }
                }
            });
        }
    }

    fn paint_keyboard_listeners(&mut self, window: &mut Window, cx: &App) {
        let key_down_listeners = mem::take(&mut self.key_down_listeners);
        let key_up_listeners = mem::take(&mut self.key_up_listeners);
        let modifiers_changed_listeners = mem::take(&mut self.modifiers_changed_listeners);
        if let Some(context) = self.key_context.clone() {
            window.set_key_context(context);
        }

        for listener in key_down_listeners {
            window.on_key_event(move |event: &KeyDownEvent, phase, window, cx| {
                listener(event, phase, window, cx);
            });
        }

        for listener in key_up_listeners {
            window.on_key_event(move |event: &KeyUpEvent, phase, window, cx| {
                listener(event, phase, window, cx);
            });
        }

        for listener in modifiers_changed_listeners {
            window.on_modifiers_changed(move |event: &ModifiersChangedEvent, window, cx| {
                listener(event, window, cx);
            });
        }

        for mut table in mem::take(&mut self.action_tables) {
            table.evaluate_conditions(cx);
            window.next_frame.dispatch_tree.on_action_table(table);
        }
    }

    fn paint_hover_group_handler(&self, window: &mut Window, cx: &mut App) {
        let group_hitbox =
            self.group_hover_style.as_ref().and_then(|group_hover| GroupHitboxes::get(&group_hover.group, cx));

        if let Some(group_hitbox) = group_hitbox {
            let was_hovered = group_hitbox.is_hovered(window);
            let current_view = window.current_view();
            window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
                let hovered = group_hitbox.is_hovered(window);
                if phase == DispatchPhase::Capture && hovered != was_hovered {
                    cx.notify(current_view);
                }
            });
        }
    }

    fn paint_scroll_listener(&self, hitbox: &Hitbox, style: &Style, window: &mut Window, _cx: &mut App) {
        if let Some(scroll_offset) = self.scroll_offset.clone() {
            let ongoing_scroll = self.ongoing_scroll.clone();
            let overflow = style.overflow;
            let allow_concurrent_scroll = style.allow_concurrent_scroll;
            let restrict_scroll_to_axis = style.restrict_scroll_to_axis;
            let line_height = window.line_height();
            let hitbox = hitbox.clone();
            let current_view = window.current_view();
            let scroll_max = self.scroll_max;
            window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && hitbox.should_handle_scroll(window) {
                    let mut scroll_offset = scroll_offset.borrow_mut();
                    let old_scroll_offset = *scroll_offset;
                    let mut delta = event.delta.pixel_delta(line_height);

                    if restrict_scroll_to_axis
                        && event.delta.precise()
                        && let Some(ongoing_scroll) = &ongoing_scroll
                    {
                        ongoing_scroll.borrow_mut().filter(&mut delta, event.touch_phase);
                    }

                    let mut delta_x = match overflow.x {
                        Overflow::Scroll if !delta.x.is_zero() => delta.x,
                        Overflow::Scroll if !restrict_scroll_to_axis && overflow.y != Overflow::Scroll => delta.y,
                        Overflow::Scroll | Overflow::Visible | Overflow::Clip | Overflow::Hidden => Pixels::ZERO,
                    };
                    let mut delta_y = match overflow.y {
                        Overflow::Scroll if !delta.y.is_zero() => delta.y,
                        Overflow::Scroll if !restrict_scroll_to_axis && overflow.x != Overflow::Scroll => delta.x,
                        Overflow::Scroll | Overflow::Visible | Overflow::Clip | Overflow::Hidden => Pixels::ZERO,
                    };
                    if !allow_concurrent_scroll && !delta_x.is_zero() && !delta_y.is_zero() {
                        if delta_x.abs() > delta_y.abs() {
                            delta_y = Pixels::ZERO;
                        } else {
                            delta_x = Pixels::ZERO;
                        }
                    }
                    *scroll_offset = wheel_scrolled_offset(*scroll_offset, point(delta_x, delta_y), scroll_max);
                    if *scroll_offset != old_scroll_offset {
                        cx.notify(current_view);
                    }
                }
            });
        }
    }

    /// Compute the visual style for this element, based on the current bounds and the element's state.
    pub(crate) fn compute_style(
        &self,
        global_id: Option<&GlobalElementId>,
        hitbox: Option<&Hitbox>,
        window: &mut Window,
        cx: &mut App,
    ) -> Style {
        window.with_optional_element_state(global_id, |element_state, window| {
            let mut element_state = element_state.map(Option::unwrap_or_default);
            let style = self.compute_style_internal(hitbox, element_state.as_mut(), window, cx);
            (style, element_state)
        })
    }

    /// Called from internal methods that have already called with_element_state.
    fn compute_style_internal(
        &self,
        hitbox: Option<&Hitbox>,
        element_state: Option<&mut InteractiveElementState>,
        window: &mut Window,
        cx: &mut App,
    ) -> Style {
        let mut style = Style::default();
        style.refine(&self.base_style);

        if let Some(focus_handle) = self.tracked_focus_handle.as_ref() {
            if let Some(in_focus_style) = self.in_focus_style.as_ref()
                && focus_handle.within_focused(window, cx)
            {
                style.refine(in_focus_style);
            }

            if let Some(focus_style) = self.focus_style.as_ref()
                && focus_handle.is_focused(window)
            {
                style.refine(focus_style);
            }

            if let Some(focus_visible_style) = self.focus_visible_style.as_ref()
                && focus_handle.is_focused(window)
                && window.last_input_was_keyboard()
            {
                style.refine(focus_visible_style);
            }
        }

        if !cx.has_active_drag() {
            if let Some(group_hover) = self.group_hover_style.as_ref() {
                let is_group_hovered = if let Some(group_hitbox_id) = GroupHitboxes::get(&group_hover.group, cx) {
                    group_hitbox_id.is_hovered(window)
                } else if let Some(element_state) = element_state.as_ref() {
                    element_state.hover_state.as_ref().is_some_and(|state| state.borrow().group)
                } else {
                    false
                };

                if is_group_hovered {
                    style.refine(&group_hover.style);
                }
            }

            if let Some(hover_style) = self.hover_style.as_ref() {
                let is_hovered = if let Some(hitbox) = hitbox {
                    hitbox.is_hovered(window)
                } else if let Some(element_state) = element_state.as_ref() {
                    element_state.hover_state.as_ref().is_some_and(|state| state.borrow().element)
                } else {
                    false
                };

                if is_hovered {
                    style.refine(hover_style);
                }
            }
        }

        if let Some(hitbox) = hitbox
            && let Some(drag) = cx.active_drag.take()
        {
            let can_drop = self
                .can_drop_predicate
                .as_ref()
                .is_none_or(|can_drop_predicate| can_drop_predicate(drag.value.as_ref(), window, cx));

            if can_drop {
                for (state_type, group_drag_style) in &self.group_drag_over_styles {
                    if let Some(group_hitbox_id) = GroupHitboxes::get(&group_drag_style.group, cx)
                        && *state_type == drag.value.as_ref().type_id()
                        && group_hitbox_id.is_hovered(window)
                    {
                        style.refine(&group_drag_style.style);
                    }
                }

                for (state_type, build_drag_over_style) in &self.drag_over_styles {
                    if *state_type == drag.value.as_ref().type_id() && hitbox.is_hovered(window) {
                        style.refine(&build_drag_over_style(drag.value.as_ref(), window, cx));
                    }
                }
            }

            style.mouse_cursor = drag.cursor_style;
            cx.active_drag = Some(drag);
        }

        if let Some(element_state) = element_state {
            let clicked_state = element_state.clicked_state.get_or_insert_with(Default::default).borrow();
            if clicked_state.group
                && let Some(group) = self.group_active_style.as_ref()
            {
                style.refine(&group.style);
            }

            if let Some(active_style) = self.active_style.as_ref()
                && clicked_state.element
            {
                style.refine(active_style);
            }
        }

        style
    }
}

/// A trait for elements that want to use the standard GPUI event handlers that don't
/// require any state.
pub trait InteractiveElement: Sized {
    /// Retrieve the interactivity state associated with this element.
    fn interactivity(&mut self) -> &mut Interactivity;

    /// Assign this element to a group of elements that can be styled together.
    fn group(mut self, group: impl Into<SharedString>) -> Self {
        self.interactivity().group = Some(group.into());
        self
    }

    /// Assign this element an ID, so that it can be used with interactivity.
    fn id(mut self, id: impl Into<ElementId>) -> Stateful<Self> {
        self.interactivity().element_id = Some(id.into());

        Stateful { element: self }
    }

    /// Applies focused styles while the handle is focused.
    fn track_focus(mut self, focus_handle: &FocusHandle) -> Self {
        self.interactivity().focusable = true;
        self.interactivity().tracked_focus_handle = Some(focus_handle.clone());
        self
    }

    /// When false the element keeps its tab-index order but isn't keyboard-reachable, e.g. a container whose
    /// `focus_next` reaches its first inner stop. Use only with `tab_index`.
    fn tab_stop(mut self, tab_stop: bool) -> Self {
        self.interactivity().tab_stop = tab_stop;
        self
    }

    /// Also makes this a tab stop; use only within a `tab_group` so other elements' tab indices aren't affected.
    fn tab_index(mut self, index: isize) -> Self {
        self.interactivity().focusable = true;
        self.interactivity().tab_index = Some(index);
        self.interactivity().tab_stop = true;
        self
    }

    /// A tab group takes one place in the tab order and restarts its children's indices at 0, so they can be
    /// reordered without renumbering the whole app.
    fn tab_group(mut self) -> Self {
        self.interactivity().tab_group = true;
        if self.interactivity().tab_index.is_none() {
            self.interactivity().tab_index = Some(0);
        }
        self
    }

    /// Set the keymap context for this element. This will be used to determine
    /// which action to dispatch from the keymap.
    fn key_context<C, E>(mut self, key_context: C) -> Self
    where
        C: TryInto<KeyContext, Error = E>,
        E: fmt::Display,
    {
        match key_context.try_into() {
            Ok(key_context) => self.interactivity().key_context = Some(key_context),
            Err(error) => log::error!("{error:#}"),
        }
        self
    }

    /// Apply the given style to this element when the mouse hovers over it.
    fn hover(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        self.interactivity().hover_style = Some(Box::new(f(StyleRefinement::default())));
        self
    }

    /// Apply the given style to this element when the mouse hovers over a group member.
    fn group_hover(
        mut self,
        group_name: impl Into<SharedString>,
        f: impl FnOnce(StyleRefinement) -> StyleRefinement,
    ) -> Self {
        self.interactivity().group_hover_style =
            Some(GroupStyle { group: group_name.into(), style: Box::new(f(StyleRefinement::default())) });
        self
    }

    #[inline(always)]
    fn on_mouse_down(
        mut self,
        button: MouseButton,
        listener: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.interactivity().on_mouse_down(button, listener);
        self
    }

    fn capture_any_mouse_down(mut self, listener: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static) -> Self {
        self.interactivity().capture_any_mouse_down(listener);
        self
    }

    fn on_mouse_up(
        mut self,
        button: MouseButton,
        listener: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.interactivity().on_mouse_up(button, listener);
        self
    }

    fn capture_any_mouse_up(mut self, listener: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static) -> Self {
        self.interactivity().capture_any_mouse_up(listener);
        self
    }

    /// Fires during the capture phase for mouse downs outside this element's bounds.
    fn on_mouse_down_out(mut self, listener: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static) -> Self {
        self.interactivity().on_mouse_down_out(listener);
        self
    }

    fn on_mouse_move(mut self, listener: impl Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static) -> Self {
        self.interactivity().on_mouse_move(listener);
        self
    }

    fn on_mouse_exit(mut self, listener: impl Fn(&MouseExitEvent, &mut Window, &mut App) + 'static) -> Self {
        self.interactivity().on_mouse_exit(listener);
        self
    }

    /// Fires for every move, inside or outside this element, while a drag started on it is active; for
    /// non drag-and-drop interactions like resizing.
    fn on_drag_move<T: 'static>(
        mut self,
        listener: impl Fn(&DragMoveEvent<T>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.interactivity().on_drag_move(listener);
        self
    }

    fn on_scroll_wheel(mut self, listener: impl Fn(&ScrollWheelEvent, &mut Window, &mut App) + 'static) -> Self {
        self.interactivity().on_scroll_wheel(listener);
        self
    }

    fn on_pinch(mut self, listener: impl Fn(&PinchEvent, &mut Window, &mut App) + 'static) -> Self {
        self.interactivity().on_pinch(listener);
        self
    }

    /// How a view handles actions: the table is built once, and attaching costs one push per frame.
    fn action_table<V: 'static>(mut self, entity: &Entity<V>, table: &'static ActionTable<V>) -> Self {
        self.interactivity().action_table(entity, table);
        self
    }

    fn on_key_down(mut self, listener: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static) -> Self {
        self.interactivity().on_key_down(listener);
        self
    }

    #[inline(always)]
    fn on_modifiers_changed(
        mut self,
        listener: impl Fn(&ModifiersChangedEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.interactivity().on_modifiers_changed(listener);
        self
    }

    /// Apply the given style when the given data type is dragged over this element.
    fn drag_over<S: 'static>(
        mut self,
        f: impl 'static + Fn(StyleRefinement, &S, &mut Window, &mut App) -> StyleRefinement,
    ) -> Self {
        self.interactivity().drag_over_styles.push((
            TypeId::of::<S>(),
            Box::new(move |currently_dragged: &dyn Any, window, cx| {
                f(
                    StyleRefinement::default(),
                    currently_dragged.downcast_ref::<S>().expect("drag over styles are keyed by their type id"),
                    window,
                    cx,
                )
            }),
        ));
        self
    }

    /// Apply the given style when the given data type is dragged over this element's group.
    fn group_drag_over<S: 'static>(
        mut self,
        group_name: impl Into<SharedString>,
        f: impl FnOnce(StyleRefinement) -> StyleRefinement,
    ) -> Self {
        self.interactivity().group_drag_over_styles.push((
            TypeId::of::<S>(),
            GroupStyle { group: group_name.into(), style: Box::new(f(StyleRefinement::default())) },
        ));
        self
    }

    /// Fires whether or not the drag started on this element.
    fn on_drop<T: 'static>(mut self, listener: impl Fn(&T, &mut Window, &mut App) + 'static) -> Self {
        self.interactivity().on_drop(listener);
        self
    }

    /// Use the given predicate to determine whether or not a drop event should be dispatched to this element.
    /// The fluent API equivalent to [`Interactivity::can_drop`].
    fn can_drop(mut self, predicate: impl Fn(&dyn Any, &mut Window, &mut App) -> bool + 'static) -> Self {
        self.interactivity().can_drop(predicate);
        self
    }

    /// Typically `block_mouse_except_scroll` should be preferred.
    fn occlude(mut self) -> Self {
        self.interactivity().occlude_mouse();
        self
    }

    /// Set the bounds of this element as a window control area for the platform window.
    /// The fluent API equivalent to [`Interactivity::window_control_area`].
    fn window_control_area(mut self, area: WindowControlArea) -> Self {
        self.interactivity().window_control_area(area);
        self
    }

    /// See [`Hitbox::is_hovered`] for details.
    fn block_mouse_except_scroll(mut self) -> Self {
        self.interactivity().block_mouse_except_scroll();
        self
    }

    /// Like CSS `:focus-visible`: applies only when focused via keyboard navigation; requires
    /// [`InteractiveElement::track_focus`].
    fn focus_visible(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self {
        self.interactivity().focus_visible_style = Some(Box::new(f(StyleRefinement::default())));
        self
    }
}

/// A trait for elements that want to use the standard GPUI interactivity features
/// that require state.
pub trait StatefulInteractiveElement: InteractiveElement {
    /// Set the overflow x and y to scroll.
    fn overflow_scroll(mut self) -> Self {
        self.interactivity().base_style.overflow.x = Some(Overflow::Scroll);
        self.interactivity().base_style.overflow.y = Some(Overflow::Scroll);
        self
    }

    /// Set the overflow x to scroll.
    fn overflow_x_scroll(mut self) -> Self {
        self.interactivity().base_style.overflow.x = Some(Overflow::Scroll);
        self
    }

    /// Set the overflow y to scroll.
    fn overflow_y_scroll(mut self) -> Self {
        self.interactivity().base_style.overflow.y = Some(Overflow::Scroll);
        self
    }

    /// See [`Style::restrict_scroll_to_axis`](crate::Style::restrict_scroll_to_axis).
    fn restrict_scroll_to_axis(mut self) -> Self {
        self.interactivity().base_style.restrict_scroll_to_axis = Some(true);
        self
    }

    /// Track the scroll state of this element with the given handle.
    fn track_scroll(mut self, scroll_handle: &ScrollHandle) -> Self {
        self.interactivity().tracked_scroll_handle = Some(scroll_handle.clone());
        self
    }

    /// Set the given styles to be applied when this element is active.
    fn active(mut self, f: impl FnOnce(StyleRefinement) -> StyleRefinement) -> Self
    where
        Self: Sized,
    {
        self.interactivity().active_style = Some(Box::new(f(StyleRefinement::default())));
        self
    }

    #[inline(always)]
    fn on_click(mut self, listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self
    where
        Self: Sized,
    {
        self.interactivity().on_click(listener);
        self
    }

    fn on_aux_click(mut self, listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self
    where
        Self: Sized,
    {
        self.interactivity().on_aux_click(listener);
        self
    }

    /// Builds the view rendering the dragged value, given the click offset from the parent's origin; also serves
    /// as 'on drag start' for [`InteractiveElement::on_drag_move`].
    fn on_drag<T, W>(
        mut self,
        value: T,
        constructor: impl Fn(&T, Point<Pixels>, &mut Window, &mut App) -> Entity<W> + 'static,
    ) -> Self
    where
        Self: Sized,
        T: 'static,
        W: 'static + Render,
    {
        self.interactivity().on_drag(value, constructor);
        self
    }

    /// Gets `true` on hover start and `false` on end, including layout changes under a stationary mouse.
    /// Keyboard input suppresses hover until the next mouse move or mouse down.
    fn on_hover(mut self, listener: impl Fn(&bool, &mut Window, &mut App) + 'static) -> Self
    where
        Self: Sized,
    {
        self.interactivity().on_hover(listener);
        self
    }

    /// Constructs a tooltip when the element is hovered or long-pressed.
    /// The fluent API equivalent to [`Interactivity::tooltip`].
    fn tooltip(mut self, build_tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self
    where
        Self: Sized,
    {
        self.interactivity().tooltip(build_tooltip);
        self
    }

    /// The tooltip itself is hoverable, so it stays while the mouse moves into it.
    fn hoverable_tooltip(mut self, build_tooltip: impl Fn(&mut Window, &mut App) -> AnyView + 'static) -> Self
    where
        Self: Sized,
    {
        self.interactivity().hoverable_tooltip(build_tooltip);
        self
    }

    fn tooltip_show_delay(mut self, delay: Duration) -> Self
    where
        Self: Sized,
    {
        self.interactivity().tooltip_show_delay(delay);
        self
    }
}

pub(crate) type MouseDownListener =
    Box<dyn Fn(&MouseDownEvent, DispatchPhase, &Hitbox, &mut Window, &mut App) + 'static>;
pub(crate) type MouseUpListener = Box<dyn Fn(&MouseUpEvent, DispatchPhase, &Hitbox, &mut Window, &mut App) + 'static>;
pub(crate) type MousePressureListener =
    Box<dyn Fn(&MousePressureEvent, DispatchPhase, &Hitbox, &mut Window, &mut App) + 'static>;
pub(crate) type MouseMoveListener =
    Box<dyn Fn(&MouseMoveEvent, DispatchPhase, &Hitbox, &mut Window, &mut App) + 'static>;
pub(crate) type MouseExitListener =
    Box<dyn Fn(&MouseExitEvent, DispatchPhase, &Hitbox, &mut Window, &mut App) + 'static>;

pub(crate) type ScrollWheelListener =
    Box<dyn Fn(&ScrollWheelEvent, DispatchPhase, &Hitbox, &mut Window, &mut App) + 'static>;

pub(crate) type PinchListener = Box<dyn Fn(&PinchEvent, DispatchPhase, &Hitbox, &mut Window, &mut App) + 'static>;

pub(crate) type ClickListener = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

pub(crate) struct DragListener {
    value: Arc<dyn Any>,
    render: Box<dyn Fn(&dyn Any, Point<Pixels>, &mut Window, &mut App) -> AnyView + 'static>,
}

type ChildrenPrepaintListener = Box<dyn Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + 'static>;

type DragOverStyle = Box<dyn Fn(&dyn Any, &mut Window, &mut App) -> StyleRefinement>;

type DropListener = Box<dyn Fn(&dyn Any, &mut Window, &mut App) + 'static>;

type CanDropPredicate = Box<dyn Fn(&dyn Any, &mut Window, &mut App) -> bool + 'static>;

pub(crate) struct TooltipBuilder {
    build: Rc<dyn Fn(&mut Window, &mut App) -> AnyView + 'static>,
    hoverable: bool,
}

pub(crate) type KeyDownListener = Box<dyn Fn(&KeyDownEvent, DispatchPhase, &mut Window, &mut App) + 'static>;

pub(crate) type KeyUpListener = Box<dyn Fn(&KeyUpEvent, DispatchPhase, &mut Window, &mut App) + 'static>;

pub(crate) type ModifiersChangedListener = Box<dyn Fn(&ModifiersChangedEvent, &mut Window, &mut App) + 'static>;

/// Construct a new [`Div`] element.
pub fn div() -> Div {
    Div {
        interactivity: InteractivityBox::new(),
        children: SmallVec::default(),
        prepaint_listener: None,
        prepaint_order_fn: None,
    }
}

/// Divs built during a frame (nearly all) live in the element arena, which outlives the frame's elements,
/// to avoid a heap allocation each.
enum InteractivityBox {
    Arena(crate::ArenaBox<Interactivity>),
    Heap(Box<Interactivity>),
}

impl InteractivityBox {
    /// Builds the `Interactivity` in place, since moving one in would copy over a kilobyte.
    #[inline]
    fn new() -> Self {
        if crate::window::draw_in_progress() {
            Self::Arena(crate::window::with_element_arena(|arena| arena.alloc(Interactivity::default)))
        } else {
            Self::Heap(Box::default())
        }
    }
}

impl std::ops::Deref for InteractivityBox {
    type Target = Interactivity;

    #[inline]
    fn deref(&self) -> &Interactivity {
        match self {
            Self::Arena(interactivity) => interactivity,
            Self::Heap(interactivity) => interactivity,
        }
    }
}

impl std::ops::DerefMut for InteractivityBox {
    #[inline]
    fn deref_mut(&mut self) -> &mut Interactivity {
        match self {
            Self::Arena(interactivity) => interactivity,
            Self::Heap(interactivity) => interactivity,
        }
    }
}

/// A [`Div`] element, the all-in-one element for building complex UIs in GPUI.
pub struct Div {
    // Kept out of line because builder methods move the `Div` by value on every call,
    // and `Interactivity` is over a kilobyte.
    interactivity: InteractivityBox,
    children: SmallVec<[AnyElement; 2]>,
    prepaint_listener: Option<ChildrenPrepaintListener>,
    prepaint_order_fn: Option<Box<dyn Fn(&mut Window, &mut App) -> SmallVec<[usize; 8]>>>,
}

impl Div {
    /// Add a listener to be called when the children of this `Div` are prepainted.
    /// This allows you to store the [`Bounds`] of the children for later use.
    pub fn on_children_prepainted(
        mut self,
        listener: impl Fn(Vec<Bounds<Pixels>>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.prepaint_listener = Some(Box::new(listener));
        self
    }

    /// Returns each child index exactly once; for when one child's prepaint affects state another reads (e.g. the
    /// split editor with an autoscroll request goes first so the other sees its scroll).
    pub fn with_dynamic_prepaint_order(
        mut self,
        order_fn: impl Fn(&mut Window, &mut App) -> SmallVec<[usize; 8]> + 'static,
    ) -> Self {
        self.prepaint_order_fn = Some(Box::new(order_fn));
        self
    }
}

pub struct DivFrameState {
    child_layout_ids: SmallVec<[LayoutId; 2]>,
}

impl Styled for Div {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.interactivity.base_style
    }
}

impl InteractiveElement for Div {
    fn interactivity(&mut self) -> &mut Interactivity {
        &mut self.interactivity
    }
}

impl ParentElement for Div {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl Element for Div {
    type RequestLayoutState = DivFrameState;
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
        let mut child_layout_ids = SmallVec::new();
        let layout_id = self.interactivity.request_layout(global_id, window, cx, |style, window, cx| {
            window.with_text_style(style.text_style().cloned(), |window| {
                child_layout_ids =
                    self.children.iter_mut().map(|child| child.request_layout(window, cx)).collect::<SmallVec<_>>();
                window.request_layout(&style, child_layout_ids.iter().copied(), cx)
            })
        });

        (layout_id, DivFrameState { child_layout_ids })
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Hitbox> {
        let has_prepaint_listener = self.prepaint_listener.is_some();
        let mut children_bounds =
            Vec::with_capacity(if has_prepaint_listener { request_layout.child_layout_ids.len() } else { 0 });

        let mut child_min = point(Pixels::MAX, Pixels::MAX);
        let mut child_max = Point::default();
        let content_size = if request_layout.child_layout_ids.is_empty() {
            bounds.size
        } else if let Some(scroll_handle) = self.interactivity.tracked_scroll_handle.as_ref() {
            let mut state = scroll_handle.0.borrow_mut();
            state.child_bounds = Vec::with_capacity(request_layout.child_layout_ids.len());
            for child_layout_id in &request_layout.child_layout_ids {
                let child_bounds = window.layout_bounds(*child_layout_id);
                child_min = child_min.min(&child_bounds.origin);
                child_max = child_max.max(&child_bounds.bottom_right());
                state.child_bounds.push(child_bounds);
            }
            (child_max - child_min).into()
        } else {
            for child_layout_id in &request_layout.child_layout_ids {
                let child_bounds = window.layout_bounds(*child_layout_id);
                child_min = child_min.min(&child_bounds.origin);
                child_max = child_max.max(&child_bounds.bottom_right());

                if has_prepaint_listener {
                    children_bounds.push(child_bounds);
                }
            }
            (child_max - child_min).into()
        };

        self.interactivity.prepaint(
            global_id,
            bounds,
            content_size,
            window,
            cx,
            |style, scroll_offset, hitbox, window, cx| {
                // skip children
                if style.display == Display::None {
                    return hitbox;
                }

                window.with_element_offset(scroll_offset, |window| {
                    if let Some(order_fn) = &self.prepaint_order_fn {
                        let order = order_fn(window, cx);
                        for idx in order {
                            if let Some(child) = self.children.get_mut(idx) {
                                child.prepaint(window, cx);
                            }
                        }
                    } else {
                        for child in &mut self.children {
                            child.prepaint(window, cx);
                        }
                    }
                });

                if let Some(listener) = self.prepaint_listener.as_ref() {
                    listener(children_bounds, window, cx);
                }

                hitbox
            },
        )
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Option<Hitbox>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.interactivity.paint(global_id, bounds, hitbox.as_ref(), window, cx, |style, window, cx| {
            // skip children
            if style.display == Display::None {
                return;
            }

            for child in &mut self.children {
                child.paint(window, cx);
            }
        });
    }
}

impl IntoElement for Div {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

/// The interactivity struct. Powers all of the general-purpose
/// interactivity in the `Div` element.
#[derive(Default)]
pub struct Interactivity {
    /// Required for the stateful subset of interactivity, such as on_click.
    pub element_id: Option<ElementId>,
    /// Whether the element was clicked. This will only be present after layout.
    pub(crate) active: Option<bool>,
    /// Whether the element was hovered. This will only be present after paint if an hitbox
    /// was created for the interactive element.
    pub(crate) hovered: Option<bool>,
    pub(crate) tooltip_id: Option<TooltipId>,
    pub(crate) content_size: Size<Pixels>,
    /// How far the content can scroll, as of this frame's prepaint.
    pub(crate) scroll_max: Point<Pixels>,
    pub(crate) key_context: Option<KeyContext>,
    pub(crate) focusable: bool,
    pub(crate) tracked_focus_handle: Option<FocusHandle>,
    pub(crate) tracked_scroll_handle: Option<ScrollHandle>,
    pub(crate) scroll_offset: Option<Rc<RefCell<Point<Pixels>>>>,
    pub(crate) ongoing_scroll: Option<Rc<RefCell<OngoingScroll>>>,
    pub(crate) group: Option<SharedString>,
    /// The base style of the element, before any modifications are applied
    /// by focus, active, etc.
    pub(crate) base_style: Box<StyleRefinement>,
    pub(crate) focus_style: Option<Box<StyleRefinement>>,
    pub(crate) in_focus_style: Option<Box<StyleRefinement>>,
    pub(crate) focus_visible_style: Option<Box<StyleRefinement>>,
    pub(crate) hover_style: Option<Box<StyleRefinement>>,
    pub(crate) group_hover_style: Option<GroupStyle>,
    pub(crate) active_style: Option<Box<StyleRefinement>>,
    pub(crate) group_active_style: Option<GroupStyle>,
    pub(crate) drag_over_styles: Vec<(TypeId, DragOverStyle)>,
    pub(crate) group_drag_over_styles: Vec<(TypeId, GroupStyle)>,
    pub(crate) mouse_down_listeners: Vec<MouseDownListener>,
    pub(crate) mouse_up_listeners: Vec<MouseUpListener>,
    pub(crate) mouse_pressure_listeners: Vec<MousePressureListener>,
    pub(crate) mouse_move_listeners: Vec<MouseMoveListener>,
    pub(crate) mouse_exit_listeners: Vec<MouseExitListener>,
    pub(crate) scroll_wheel_listeners: Vec<ScrollWheelListener>,
    pub(crate) pinch_listeners: Vec<PinchListener>,
    pub(crate) key_down_listeners: Vec<KeyDownListener>,
    pub(crate) key_up_listeners: Vec<KeyUpListener>,
    pub(crate) modifiers_changed_listeners: Vec<ModifiersChangedListener>,
    pub(crate) action_tables: Vec<DispatchActionTable>,
    pub(crate) drop_listeners: Vec<(TypeId, DropListener)>,
    pub(crate) can_drop_predicate: Option<CanDropPredicate>,
    pub(crate) click_listeners: Vec<ClickListener>,
    pub(crate) aux_click_listeners: Vec<ClickListener>,
    pub(crate) drag_listener: Option<DragListener>,
    pub(crate) hover_listener: Option<Box<dyn Fn(&bool, &mut Window, &mut App)>>,
    pub(crate) tooltip_builder: Option<TooltipBuilder>,
    pub(crate) tooltip_show_delay: Option<Duration>,
    pub(crate) window_control: Option<WindowControlArea>,
    pub(crate) hitbox_behavior: HitboxBehavior,
    pub(crate) tab_index: Option<isize>,
    pub(crate) tab_group: bool,
    pub(crate) tab_stop: bool,
}

/// The per-frame state of an interactive element. Used for tracking stateful interactions like clicks
/// and scroll offsets.
#[derive(Default)]
struct InteractiveElementState {
    focus_handle: Option<FocusHandle>,
    clicked_state: Option<Rc<RefCell<ElementClickedState>>>,
    hover_state: Option<Rc<RefCell<ElementHoverState>>>,
    hover_listener_state: Option<Rc<RefCell<bool>>>,
    pending_mouse_down: Option<Rc<RefCell<Option<MouseDownEvent>>>>,
    /// [`focus_generation`](crate::Window::focus_generation) at an Enter/Space keydown; the keyup clicks only if it
    /// still matches, i.e. focus never moved (like browsers clearing pressed state on blur).
    pending_keyboard_down: Option<Rc<RefCell<Option<u64>>>>,
    scroll_offset: Option<Rc<RefCell<Point<Pixels>>>>,
    ongoing_scroll: Option<Rc<RefCell<OngoingScroll>>>,
    active_tooltip: Option<Rc<RefCell<Option<ActiveTooltip>>>>,
    /// The hitbox bounds from the latest prepaint, so a pending or visible tooltip is checked
    /// against where the element is now.
    tooltip_source_bounds: Option<Rc<Cell<Bounds<Pixels>>>>,
}

/// Whether or not the element or a group that contains it is clicked by the mouse.
#[derive(Copy, Clone, Default, Eq, PartialEq)]
struct ElementClickedState {
    /// True if this element's group has been clicked, false otherwise.
    group: bool,

    /// True if this element has been clicked, false otherwise.
    element: bool,
}

impl ElementClickedState {
    const fn is_clicked(self) -> bool {
        self.group || self.element
    }
}

/// Whether or not the element or a group that contains it is hovered.
#[derive(Copy, Clone, Default, Eq, PartialEq)]
struct ElementHoverState {
    /// True if this element's group is hovered, false otherwise.
    group: bool,

    /// True if this element is hovered, false otherwise.
    element: bool,
}

enum ActiveTooltip {
    /// Currently delaying before showing the tooltip.
    WaitingForShow { _task: Task<()> },
    /// Tooltip is visible, element was hovered or for hoverable tooltips, the tooltip was hovered.
    Visible { tooltip: AnyTooltip, is_hoverable: bool },
    /// Tooltip is visible and hoverable, but the mouse is no longer hovering. Currently delaying
    /// before hiding it.
    WaitingForHide { tooltip: AnyTooltip, _task: Task<()> },
}

fn clear_active_tooltip(active_tooltip: &Rc<RefCell<Option<ActiveTooltip>>>, window: &mut Window) {
    match active_tooltip.borrow_mut().take() {
        None | Some(ActiveTooltip::WaitingForShow { .. }) => {}
        Some(ActiveTooltip::Visible { .. } | ActiveTooltip::WaitingForHide { .. }) => window.refresh(),
    }
}

fn clear_active_tooltip_if_not_hoverable(active_tooltip: &Rc<RefCell<Option<ActiveTooltip>>>, window: &mut Window) {
    let should_clear = match active_tooltip.borrow().as_ref() {
        None | Some(ActiveTooltip::WaitingForShow { .. } | ActiveTooltip::WaitingForHide { .. }) => false,
        Some(ActiveTooltip::Visible { is_hoverable, .. }) => !is_hoverable,
    };
    if should_clear {
        active_tooltip.borrow_mut().take();
        window.refresh();
    }
}

fn set_tooltip_on_window(
    active_tooltip: &Rc<RefCell<Option<ActiveTooltip>>>,
    window: &mut Window,
) -> Option<TooltipId> {
    let tooltip = match active_tooltip.borrow().as_ref() {
        None | Some(ActiveTooltip::WaitingForShow { .. }) => return None,
        Some(ActiveTooltip::Visible { tooltip, .. } | ActiveTooltip::WaitingForHide { tooltip, .. }) => tooltip.clone(),
    };
    Some(window.set_tooltip(tooltip))
}

fn register_tooltip_mouse_handlers(
    active_tooltip: &Rc<RefCell<Option<ActiveTooltip>>>,
    tooltip_id: Option<TooltipId>,
    build_tooltip: Rc<dyn Fn(&mut Window, &mut App) -> Option<(AnyView, bool)>>,
    check_is_hovered: Rc<dyn Fn(&Window) -> bool>,
    check_is_hovered_during_prepaint: Rc<dyn Fn(&Window) -> bool>,
    show_delay: Option<Duration>,
    window: &mut Window,
) {
    let current_view = window.current_view();
    let show_delay = show_delay.unwrap_or(DEFAULT_TOOLTIP_SHOW_DELAY);

    window.on_mouse_event({
        let active_tooltip = Rc::clone(active_tooltip);
        move |_: &MouseMoveEvent, phase, window, cx| {
            handle_tooltip_mouse_move(
                &active_tooltip,
                &build_tooltip,
                &check_is_hovered,
                &check_is_hovered_during_prepaint,
                tooltip_id,
                current_view,
                phase,
                show_delay,
                window,
                cx,
            );
        }
    });

    window.on_mouse_event({
        let active_tooltip = Rc::clone(active_tooltip);
        move |_: &MouseDownEvent, _phase, window: &mut Window, _cx| {
            if !tooltip_id.is_some_and(|tooltip_id| tooltip_id.is_hovered(window)) {
                clear_active_tooltip_if_not_hoverable(&active_tooltip, window);
            }
        }
    });

    window.on_mouse_event({
        let active_tooltip = Rc::clone(active_tooltip);
        move |_: &ScrollWheelEvent, _phase, window: &mut Window, _cx| {
            // Scrolling moves content under a still pointer, so a pending tooltip would be shown
            // over whatever element ends up beneath it.
            let is_waiting_for_show =
                matches!(active_tooltip.borrow().as_ref(), Some(ActiveTooltip::WaitingForShow { .. }));
            if is_waiting_for_show {
                active_tooltip.borrow_mut().take();
            } else if !tooltip_id.is_some_and(|tooltip_id| tooltip_id.is_hovered(window)) {
                clear_active_tooltip_if_not_hoverable(&active_tooltip, window);
            }
        }
    });
}

/// Also called from window prepaint (hitboxes unavailable, so absolute bounds are used) for unrendered elements;
/// known bug: that check ignores occlusion, so a tooltip occluded after display lingers until the mouse exits.
fn handle_tooltip_mouse_move(
    active_tooltip: &Rc<RefCell<Option<ActiveTooltip>>>,
    build_tooltip: &Rc<dyn Fn(&mut Window, &mut App) -> Option<(AnyView, bool)>>,
    check_is_hovered: &Rc<dyn Fn(&Window) -> bool>,
    check_is_hovered_during_prepaint: &Rc<dyn Fn(&Window) -> bool>,
    tooltip_id: Option<TooltipId>,
    current_view: EntityId,
    phase: DispatchPhase,
    show_delay: Duration,
    window: &Window,
    cx: &mut App,
) {
    // Separates logic for what mutation should occur from applying it, to avoid overlapping
    // RefCell borrows.
    enum Action {
        None,
        CancelShow,
        ScheduleShow,
        CheckVisible,
    }

    let action = match active_tooltip.borrow().as_ref() {
        None => {
            let is_hovered = check_is_hovered(window);
            if is_hovered && phase.bubble() { Action::ScheduleShow } else { Action::None }
        }
        Some(ActiveTooltip::WaitingForShow { .. }) => {
            let is_hovered = check_is_hovered(window);
            if is_hovered { Action::None } else { Action::CancelShow }
        }
        Some(ActiveTooltip::Visible { is_hoverable, .. }) => {
            if phase.capture()
                && !check_is_hovered(window)
                && (!*is_hoverable || !tooltip_id.is_some_and(|tooltip_id| tooltip_id.is_hovered(window)))
            {
                Action::CheckVisible
            } else {
                Action::None
            }
        }
        Some(ActiveTooltip::WaitingForHide { .. }) => {
            if phase.capture()
                && (check_is_hovered(window) || tooltip_id.is_some_and(|tooltip_id| tooltip_id.is_hovered(window)))
            {
                Action::CheckVisible
            } else {
                Action::None
            }
        }
    };

    match action {
        Action::None => {}
        Action::CancelShow => {
            // Cancel waiting to show tooltip when it is no longer hovered.
            active_tooltip.borrow_mut().take();
        }
        Action::ScheduleShow => {
            let delayed_show_task = window.spawn(cx, {
                let weak_active_tooltip = Rc::downgrade(active_tooltip);
                let build_tooltip = Rc::clone(build_tooltip);
                let check_is_hovered_during_prepaint = Rc::clone(check_is_hovered_during_prepaint);
                async move |cx| {
                    cx.background_executor().timer(show_delay).await;
                    let Some(active_tooltip) = weak_active_tooltip.upgrade() else {
                        return;
                    };
                    cx.update(|window, cx| {
                        if !check_is_hovered_during_prepaint(window) {
                            active_tooltip.borrow_mut().take();
                            return;
                        }
                        show_tooltip(&active_tooltip, &build_tooltip, &check_is_hovered_during_prepaint, window, cx);
                    })
                    .ok();
                }
            });
            active_tooltip.borrow_mut().replace(ActiveTooltip::WaitingForShow { _task: delayed_show_task });
        }
        Action::CheckVisible => cx.notify(current_view),
    }
}

fn show_tooltip(
    active_tooltip: &Rc<RefCell<Option<ActiveTooltip>>>,
    build_tooltip: &Rc<dyn Fn(&mut Window, &mut App) -> Option<(AnyView, bool)>>,
    check_is_hovered_during_prepaint: &Rc<dyn Fn(&Window) -> bool>,
    window: &mut Window,
    cx: &mut App,
) {
    let new_tooltip = build_tooltip(window, cx).map(|(view, tooltip_is_hoverable)| {
        let weak_active_tooltip = Rc::downgrade(active_tooltip);
        let check_is_hovered_during_prepaint = Rc::clone(check_is_hovered_during_prepaint);
        ActiveTooltip::Visible {
            tooltip: AnyTooltip {
                view,
                mouse_position: window.mouse_position(),
                check_visible_and_update: Rc::new(move |tooltip_bounds, window, cx| {
                    let Some(active_tooltip) = weak_active_tooltip.upgrade() else {
                        return false;
                    };
                    handle_tooltip_check_visible_and_update(
                        &active_tooltip,
                        tooltip_is_hoverable,
                        &check_is_hovered_during_prepaint,
                        tooltip_bounds,
                        window,
                        cx,
                    )
                }),
            },
            is_hoverable: tooltip_is_hoverable,
        }
    });
    *active_tooltip.borrow_mut() = new_tooltip;
    window.refresh();
}

/// Runs from window prepaint because the mouse move handler doesn't run when the element isn't painted
/// (e.g. `visible_on_hover`).
fn handle_tooltip_check_visible_and_update(
    active_tooltip: &Rc<RefCell<Option<ActiveTooltip>>>,
    tooltip_is_hoverable: bool,
    check_is_hovered: &Rc<dyn Fn(&Window) -> bool>,
    tooltip_bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &App,
) -> bool {
    // Separates logic for what mutation should occur from applying it, to avoid overlapping RefCell
    // borrows.
    enum Action {
        None,
        Hide,
        ScheduleHide(AnyTooltip),
        CancelHide(AnyTooltip),
    }

    let is_hovered =
        check_is_hovered(window) || (tooltip_is_hoverable && tooltip_bounds.contains(&window.mouse_position()));
    let action = match active_tooltip.borrow().as_ref() {
        Some(ActiveTooltip::Visible { tooltip, .. }) => {
            if is_hovered {
                Action::None
            } else if tooltip_is_hoverable {
                Action::ScheduleHide(tooltip.clone())
            } else {
                Action::Hide
            }
        }
        Some(ActiveTooltip::WaitingForHide { tooltip, .. }) => {
            if is_hovered {
                Action::CancelHide(tooltip.clone())
            } else {
                Action::None
            }
        }
        None | Some(ActiveTooltip::WaitingForShow { .. }) => Action::None,
    };

    match action {
        Action::None => {}
        Action::Hide => clear_active_tooltip(active_tooltip, window),
        Action::ScheduleHide(tooltip) => {
            let delayed_hide_task = window.spawn(cx, {
                let weak_active_tooltip = Rc::downgrade(active_tooltip);
                async move |cx| {
                    cx.background_executor().timer(HOVERABLE_TOOLTIP_HIDE_DELAY).await;
                    let Some(active_tooltip) = weak_active_tooltip.upgrade() else {
                        return;
                    };
                    if active_tooltip.borrow_mut().take().is_some() {
                        cx.update(|window, _cx| window.refresh()).ok();
                    }
                }
            });
            active_tooltip.borrow_mut().replace(ActiveTooltip::WaitingForHide { tooltip, _task: delayed_hide_task });
        }
        Action::CancelHide(tooltip) => {
            // Cancel waiting to hide tooltip when it becomes hovered.
            active_tooltip.borrow_mut().replace(ActiveTooltip::Visible { tooltip, is_hoverable: true });
        }
    }

    active_tooltip.borrow().is_some()
}

#[derive(Default)]
struct GroupHitboxes(FxHashMap<SharedString, SmallVec<[HitboxId; 1]>>);

impl Global for GroupHitboxes {}

impl GroupHitboxes {
    fn get(name: &SharedString, cx: &mut App) -> Option<HitboxId> {
        cx.default_global::<Self>().0.get(name).and_then(|bounds_stack| bounds_stack.last()).copied()
    }

    fn push(name: SharedString, hitbox_id: HitboxId, cx: &mut App) {
        cx.default_global::<Self>().0.entry(name).or_default().push(hitbox_id);
    }

    fn pop(name: &SharedString, cx: &mut App) {
        cx.default_global::<Self>().0.get_mut(name).expect("pop is paired with push").pop();
    }
}

/// A wrapper around an element that can store state, produced after assigning an ElementId.
pub struct Stateful<E> {
    pub(crate) element: E,
}

impl<E> Styled for Stateful<E>
where
    E: Styled,
{
    fn style(&mut self) -> &mut StyleRefinement {
        self.element.style()
    }
}

impl<E> StatefulInteractiveElement for Stateful<E>
where
    E: Element,
    Self: InteractiveElement,
{
}

impl<E> InteractiveElement for Stateful<E>
where
    E: InteractiveElement,
{
    fn interactivity(&mut self) -> &mut Interactivity {
        self.element.interactivity()
    }
}

impl<E> Element for Stateful<E>
where
    E: Element,
{
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.element.id()
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.element.request_layout(id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> E::PrepaintState {
        self.element.prepaint(id, bounds, state, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element.paint(id, bounds, request_layout, prepaint, window, cx);
    }
}

impl<E> IntoElement for Stateful<E>
where
    E: Element,
{
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl<E> ParentElement for Stateful<E>
where
    E: ParentElement,
{
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.element.extend(elements);
    }
}

#[derive(Default, Debug)]
struct ScrollHandleState {
    offset: Rc<RefCell<Point<Pixels>>>,
    ongoing_scroll: Rc<RefCell<OngoingScroll>>,
    bounds: Bounds<Pixels>,
    max_offset: Point<Pixels>,
    child_bounds: Vec<Bounds<Pixels>>,
    scroll_to_bottom: bool,
    overflow: Point<Overflow>,
    active_item: Option<ScrollActiveItem>,
}

#[derive(Default, Debug, Clone, Copy)]
struct ScrollActiveItem {
    index: usize,
    strategy: ScrollStrategy,
}

#[derive(Default, Debug, Clone, Copy)]
enum ScrollStrategy {
    #[default]
    FirstVisible,
}

#[derive(Clone, Debug)]
pub struct ScrollHandle(Rc<RefCell<ScrollHandleState>>);

impl Default for ScrollHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl ScrollHandle {
    /// Construct a new scroll handle.
    pub fn new() -> Self {
        Self(Rc::default())
    }

    /// Get the current scroll offset.
    pub fn offset(&self) -> Point<Pixels> {
        *self.0.borrow().offset.borrow()
    }

    /// Get the maximum scroll offset.
    pub fn max_offset(&self) -> Point<Pixels> {
        self.0.borrow().max_offset
    }

    /// Return the bounds into which this child is painted.
    pub fn bounds(&self) -> Bounds<Pixels> {
        self.0.borrow().bounds
    }

    /// Update the active item for scrolling to in prepaint.
    pub fn scroll_to_item(&self, ix: usize) {
        let mut state = self.0.borrow_mut();
        state.active_item = Some(ScrollActiveItem { index: ix, strategy: ScrollStrategy::default() });
    }

    /// Records this frame's overflow and bounds, then scrolls to the requested item.
    /// Returns whether a scroll to the bottom was requested.
    fn begin_frame(&self, overflow: Point<Overflow>, bounds: Bounds<Pixels>) -> bool {
        let scroll_to_bottom = {
            let mut state = self.0.borrow_mut();
            state.overflow = overflow;
            // Scrolling to an item needs this frame's values: what the handle
            // remembers is from the last frame, and empty on the first draw.
            state.bounds = bounds;
            mem::take(&mut state.scroll_to_bottom)
        };
        self.scroll_to_active_item();
        scroll_to_bottom
    }

    fn scroll_to_active_item(&self) {
        let mut state = self.0.borrow_mut();

        let Some(active_item) = state.active_item else {
            return;
        };

        let active_item = match state.child_bounds.get(active_item.index) {
            Some(bounds) => {
                let mut scroll_offset = state.offset.borrow_mut();

                match active_item.strategy {
                    ScrollStrategy::FirstVisible => {
                        if state.overflow.y == Overflow::Scroll {
                            let child_height = bounds.size.height;
                            let viewport_height = state.bounds.size.height;
                            if child_height > viewport_height || bounds.top() + scroll_offset.y < state.bounds.top() {
                                scroll_offset.y = state.bounds.top() - bounds.top();
                            } else if bounds.bottom() + scroll_offset.y > state.bounds.bottom() {
                                scroll_offset.y = state.bounds.bottom() - bounds.bottom();
                            }
                        }
                    }
                }

                if state.overflow.x == Overflow::Scroll {
                    let child_width = bounds.size.width;
                    let viewport_width = state.bounds.size.width;
                    if child_width > viewport_width || bounds.left() + scroll_offset.x < state.bounds.left() {
                        scroll_offset.x = state.bounds.left() - bounds.left();
                    } else if bounds.right() + scroll_offset.x > state.bounds.right() {
                        scroll_offset.x = state.bounds.right() - bounds.right();
                    }
                }
                None
            }
            None => Some(active_item),
        };
        state.active_item = active_item;
    }

    /// The offset is from the parent's top left to the first child's top left, so it goes negative scrolling down.
    pub fn set_offset(&self, position: Point<Pixels>) {
        let state = self.0.borrow();
        *state.offset.borrow_mut() = position;
    }
}

/// The offset after a wheel scroll by `delta`, clamped so a render before the next prepaint never
/// reads an out-of-range offset. A stationary axis may hold a programmatic offset for the next layout.
fn wheel_scrolled_offset(mut offset: Point<Pixels>, delta: Point<Pixels>, scroll_max: Point<Pixels>) -> Point<Pixels> {
    if !delta.x.is_zero() {
        offset.x = (offset.x + delta.x).clamp(-scroll_max.x, px(0.));
    }
    if !delta.y.is_zero() {
        offset.y = (offset.y + delta.y).clamp(-scroll_max.y, px(0.));
    }
    offset
}

#[cfg(test)]
mod tests {
    use super::InteractivityBox;
    use super::wheel_scrolled_offset;
    use crate::point;
    use crate::px;

    #[test]
    fn wheel_scrolled_offset_stays_in_range() {
        let max = point(px(100.), px(50.));
        let scroll = |offset, delta| wheel_scrolled_offset(offset, delta, max);
        assert_eq!(scroll(point(px(0.), px(0.)), point(px(40.), px(0.))), point(px(0.), px(0.)));
        assert_eq!(scroll(point(px(0.), px(0.)), point(px(-500.), px(-20.))), point(px(-100.), px(-20.)));
        assert_eq!(scroll(point(px(-100.), px(-50.)), point(px(-40.), px(-40.))), point(px(-100.), px(-50.)));
        assert_eq!(scroll(point(px(-30.), px(0.)), point(px(10.), px(0.))), point(px(-20.), px(0.)));
    }

    #[test]
    fn wheel_scrolled_offset_keeps_a_stationary_axis() {
        // A programmatic offset beyond the current max waits for the next layout.
        let offset = wheel_scrolled_offset(point(px(-300.), px(0.)), point(px(0.), px(-10.)), point(px(100.), px(50.)));
        assert_eq!(offset, point(px(-300.), px(-10.)));
    }

    #[test]
    fn interactivity_is_heap_allocated_outside_a_draw() {
        let mut interactivity = InteractivityBox::new();
        assert!(matches!(interactivity, InteractivityBox::Heap(_)));
        interactivity.focusable = true;
        assert!(interactivity.focusable);
    }
}
