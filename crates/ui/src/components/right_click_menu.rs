use std::cell::RefCell;
use std::rc::Rc;

use gpui::Anchor;
use gpui::AnyElement;
use gpui::App;
use gpui::Bounds;
use gpui::DismissEvent;
use gpui::DispatchPhase;
use gpui::Element;
use gpui::ElementId;
use gpui::Entity;
use gpui::Focusable as _;
use gpui::GlobalElementId;
use gpui::Hitbox;
use gpui::HitboxBehavior;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::LayoutId;
use gpui::ManagedView;
use gpui::MouseButton;
use gpui::MouseDownEvent;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::Point;
use gpui::Size;
use gpui::Window;
use gpui::anchored;
use gpui::deferred;
use gpui::div;
use gpui::px;

pub struct RightClickMenu<M: ManagedView> {
    id: ElementId,
    #[allow(clippy::type_complexity)]
    child_builder: Option<Box<dyn FnOnce(bool, &mut Window, &mut App) -> AnyElement + 'static>>,
    #[allow(clippy::type_complexity)]
    menu_builder: Option<Rc<dyn Fn(&mut Window, &mut App) -> Option<Entity<M>> + 'static>>,
    anchor: Option<Anchor>,
    attach: Option<Anchor>,
    size_full: bool,
}

impl<M: ManagedView> RightClickMenu<M> {
    /// Makes the handle fill its parent, e.g. to wrap a scroll container.
    pub const fn size_full(mut self) -> Self {
        self.size_full = true;
        self
    }

    pub fn menu(mut self, f: impl Fn(&mut Window, &mut App) -> Entity<M> + 'static) -> Self {
        self.menu_builder = Some(Rc::new(move |window, cx| Some(f(window, cx))));
        self
    }

    pub fn maybe_menu(mut self, f: impl Fn(&mut Window, &mut App) -> Option<Entity<M>> + 'static) -> Self {
        self.menu_builder = Some(Rc::new(f));
        self
    }

    pub fn trigger<F, E>(mut self, e: F) -> Self
    where
        F: FnOnce(bool, &mut Window, &mut App) -> E + 'static,
        E: IntoElement + 'static,
    {
        self.child_builder =
            Some(Box::new(move |is_menu_active, window, cx| e(is_menu_active, window, cx).into_any_element()));
        self
    }

    fn with_element_state<R>(
        &mut self,
        global_id: &GlobalElementId,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&mut Self, &mut MenuHandleElementState<M>, &mut Window, &mut App) -> R,
    ) -> R {
        window.with_optional_element_state::<MenuHandleElementState<M>, _>(Some(global_id), |element_state, window| {
            let mut element_state = element_state.expect("global id is provided").unwrap_or_default();
            let result = f(self, &mut element_state, window, cx);
            (result, Some(element_state))
        })
    }
}

/// Creates a [`RightClickMenu`].
pub fn right_click_menu<M: ManagedView>(id: impl Into<ElementId>) -> RightClickMenu<M> {
    RightClickMenu {
        id: id.into(),
        child_builder: None,
        menu_builder: None,
        anchor: None,
        attach: None,
        size_full: false,
    }
}

struct MenuHandleElementState<M> {
    menu: Rc<RefCell<Option<Entity<M>>>>,
    position: Rc<RefCell<Point<Pixels>>>,
}

impl<M> Clone for MenuHandleElementState<M> {
    fn clone(&self) -> Self {
        Self { menu: Rc::clone(&self.menu), position: Rc::clone(&self.position) }
    }
}

impl<M> Default for MenuHandleElementState<M> {
    fn default() -> Self {
        Self { menu: Rc::default(), position: Rc::default() }
    }
}

pub struct RequestLayoutState {
    child_layout_id: Option<LayoutId>,
    child_element: Option<AnyElement>,
    menu_element: Option<AnyElement>,
}

pub struct PrepaintState {
    hitbox: Hitbox,
    child_bounds: Option<Bounds<Pixels>>,
}

impl<M: ManagedView> Element for RightClickMenu<M> {
    type RequestLayoutState = RequestLayoutState;
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.with_element_state(
            id.expect("right click menu has an id"),
            window,
            cx,
            |this, element_state, window, cx| {
                let mut menu_layout_id = None;

                let menu_element = element_state.menu.borrow_mut().as_mut().map(|menu| {
                    let mut anchored = anchored().snap_to_window_with_margin(px(8.));
                    if let Some(anchor) = this.anchor {
                        anchored = anchored.anchor(anchor);
                    }
                    anchored = anchored.position(*element_state.position.borrow());

                    let mut element =
                        deferred(anchored.child(div().occlude().child(menu.clone()))).with_priority(1).into_any();

                    menu_layout_id = Some(element.request_layout(window, cx));
                    element
                });

                let mut child_element = this
                    .child_builder
                    .take()
                    .map(|child_builder| (child_builder)(element_state.menu.borrow().is_some(), window, cx));

                let child_layout_id =
                    child_element.as_mut().map(|child_element| child_element.request_layout(window, cx));

                let mut style = gpui::Style::default();
                if this.size_full {
                    style.size = Size::full();
                }
                let layout_id = window.request_layout(style, menu_layout_id.into_iter().chain(child_layout_id), cx);

                (layout_id, RequestLayoutState { child_layout_id, child_element, menu_element })
            },
        )
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> PrepaintState {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

        if let Some(child) = request_layout.child_element.as_mut() {
            child.prepaint(window, cx);
        }

        if let Some(menu) = request_layout.menu_element.as_mut() {
            menu.prepaint(window, cx);
        }

        PrepaintState {
            hitbox,
            child_bounds: request_layout.child_layout_id.map(|layout_id| window.layout_bounds(layout_id)),
        }
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        prepaint_state: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.with_element_state(
            id.expect("right click menu has an id"),
            window,
            cx,
            |this, element_state, window, cx| {
                if let Some(mut child) = request_layout.child_element.take() {
                    child.paint(window, cx);
                }

                if let Some(mut menu) = request_layout.menu_element.take() {
                    menu.paint(window, cx);
                }

                let Some(builder) = this.menu_builder.take() else {
                    return;
                };

                let attach = this.attach;
                let menu = Rc::clone(&element_state.menu);
                let position = Rc::clone(&element_state.position);
                let child_bounds = prepaint_state.child_bounds;

                let hitbox_id = prepaint_state.hitbox.id;
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble
                        && event.button == MouseButton::Right
                        && hitbox_id.is_hovered(window)
                    {
                        cx.stop_propagation();
                        window.prevent_default();

                        let Some(new_menu) = (builder)(window, cx) else {
                            return;
                        };
                        let menu2 = Rc::clone(&menu);
                        let previous_focus_handle = window.focused(cx);

                        window
                            .subscribe(&new_menu, cx, move |modal, _: &DismissEvent, window, cx| {
                                if modal.focus_handle(cx).contains_focused(window, cx)
                                    && let Some(previous_focus_handle) = previous_focus_handle.as_ref()
                                {
                                    window.focus(previous_focus_handle, cx);
                                }
                                *menu2.borrow_mut() = None;
                                window.refresh();
                            })
                            .detach();

                        // Since menus are rendered in a deferred fashion, their focus handles are
                        // not linked in the dispatch tree until after the deferred draw callback
                        // runs. We need to wait for that to happen before focusing it, so that
                        // calling `contains_focused` on the parent's focus handle returns `true`
                        // when the menu is focused. This prevents the pane's tab bar buttons from
                        // flickering when opening menus.
                        let focus_handle = new_menu.focus_handle(cx);
                        window.on_next_frame(move |window, _cx| {
                            window.on_next_frame(move |window, cx| {
                                window.focus(&focus_handle, cx);
                            });
                        });
                        *menu.borrow_mut() = Some(new_menu);
                        *position.borrow_mut() = if let Some(child_bounds) = child_bounds {
                            if let Some(attach) = attach {
                                child_bounds.corner(attach)
                            } else {
                                window.mouse_position()
                            }
                        } else {
                            window.mouse_position()
                        };
                        window.refresh();
                    }
                });
            },
        );
    }
}

impl<M: ManagedView> IntoElement for RightClickMenu<M> {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}
