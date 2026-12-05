use std::any::TypeId;
use std::any::type_name;
use std::fmt;
use std::ops::Range;

use anyhow::Result;
use refineable::Refineable as _;
use rustc_hash::FxHashSet;

use crate::AnyElement;
use crate::AnyEntity;
use crate::AnyWeakEntity;
use crate::App;
use crate::AvailableSpace;
use crate::Bounds;
use crate::ContentMask;
use crate::Element;
use crate::ElementId;
use crate::Entity;
use crate::EntityId;
use crate::GlobalElementId;
use crate::IntoElement;
use crate::LayoutId;
use crate::PaintIndex;
use crate::Pixels;
use crate::PrepaintStateIndex;
use crate::Render;
use crate::RenderOnce;
use crate::Size;
use crate::Style;
use crate::StyleRefinement;
use crate::TextStyle;
use crate::WeakEntity;
use crate::Window;

/// Type-erased view: an entity plus a render fn pointer, itself a [`View`] so it embeds via [`ViewElement`].
#[derive(Clone, Debug)]
pub struct AnyView {
    entity: AnyEntity,
    render: fn(&AnyView, &mut Window, &mut App) -> AnyElement,
}

impl<V: Render> From<Entity<V>> for AnyView {
    fn from(value: Entity<V>) -> Self {
        AnyView { entity: value.into_any(), render: any_view::render::<V> }
    }
}

impl AnyView {
    /// The subtree is recycled until [Context::notify] on the backing entity, or [Window::refresh].
    pub fn cached(self, style: StyleRefinement) -> ViewElement<AnyView> {
        self.into_element().cached(style)
    }

    /// Convert this to a weak handle.
    pub fn downgrade(&self) -> AnyWeakView {
        AnyWeakView { entity: self.entity.downgrade(), render: self.render }
    }

    /// Convert this to a [Entity] of a specific type.
    /// If this handle does not contain a view of the specified type, returns itself in an `Err` variant.
    pub fn downcast<T: 'static>(self) -> Result<Entity<T>, Self> {
        match self.entity.downcast() {
            Ok(entity) => Ok(entity),
            Err(entity) => Err(Self { entity, render: self.render }),
        }
    }

    /// Gets the [TypeId] of the underlying view.
    pub const fn entity_type(&self) -> TypeId {
        self.entity.entity_type
    }

    /// The [`EntityId`] of this view.
    pub const fn entity_id(&self) -> EntityId {
        self.entity.entity_id()
    }
}

impl PartialEq for AnyView {
    fn eq(&self, other: &Self) -> bool {
        self.entity == other.entity
    }
}

impl Eq for AnyView {}

impl View for AnyView {
    fn entity_id(&self) -> Option<EntityId> {
        Some(self.entity.entity_id())
    }

    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        (self.render)(&self, window, cx)
    }
}

impl<V: 'static + Render> IntoElement for Entity<V> {
    type Element = ViewElement<Entity<V>>;

    fn into_element(self) -> Self::Element {
        ViewElement::new(self)
    }

    #[inline(never)]
    fn into_any_element(self) -> AnyElement {
        self.into_element().into_any()
    }
}

impl IntoElement for AnyView {
    type Element = ViewElement<AnyView>;

    fn into_element(self) -> Self::Element {
        ViewElement::new(self)
    }
}

/// A weak, dynamically-typed view handle.
pub struct AnyWeakView {
    entity: AnyWeakEntity,
    render: fn(&AnyView, &mut Window, &mut App) -> AnyElement,
}

impl AnyWeakView {
    /// Upgrade to a strong `AnyView` handle, if the view is still alive.
    pub fn upgrade(&self) -> Option<AnyView> {
        let entity = self.entity.upgrade()?;
        Some(AnyView { entity, render: self.render })
    }
}

impl<V: 'static + Render> From<WeakEntity<V>> for AnyWeakView {
    fn from(view: WeakEntity<V>) -> Self {
        AnyWeakView { entity: view.into(), render: any_view::render::<V> }
    }
}

impl PartialEq for AnyWeakView {
    fn eq(&self, other: &Self) -> bool {
        self.entity == other.entity
    }
}

impl fmt::Debug for AnyWeakView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnyWeakView").field("entity_id", &self.entity.entity_id).finish_non_exhaustive()
    }
}

mod any_view {
    use crate::AnyElement;
    use crate::AnyView;
    use crate::App;
    use crate::IntoElement as _;
    use crate::Render;
    use crate::Window;

    pub(crate) fn render<V: 'static + Render>(view: &AnyView, window: &mut Window, cx: &mut App) -> AnyElement {
        let view = view.clone().downcast::<V>().expect("view type matches its render fn");
        view.update(cx, |view, cx| view.render(window, cx).into_any_element())
    }
}

/// When `entity_id()` is `Some`, it scopes the view's element ids and `cx.notify()` re-renders only this subtree.
/// Implement by hand only when a component needs both parent-supplied props and a backing entity.
pub trait View: 'static + Sized {
    /// Views keyed on the same entity must not render at the same tree position (e.g. siblings):
    /// their element state (`use_state`, scroll offsets) would silently collide. Nesting is fine.
    fn entity_id(&self) -> Option<EntityId>;

    /// Render this view into an element tree, consuming `self`.
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement;
}

/// A stateless component (`RenderOnce`) is a `View` with no identity.
impl<T: RenderOnce> View for T {
    fn entity_id(&self) -> Option<EntityId> {
        None
    }

    #[inline]
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        RenderOnce::render(self, window, cx)
    }
}

/// An entity that renders itself (`Render`) is a `View` keyed on its own id.
impl<T: Render> View for Entity<T> {
    fn entity_id(&self) -> Option<EntityId> {
        Some(Entity::entity_id(self))
    }

    #[inline]
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        self.update(cx, |this, cx| Render::render(this, window, cx).into_any_element())
    }
}

impl<T: Render> Entity<T> {
    /// Caching requires a definite size: a cached view is laid out from `style`, not measured from contents.
    pub fn cached(self, style: StyleRefinement) -> ViewElement<Entity<T>> {
        ViewElement::new(self).cached(style)
    }
}

/// The element type for [`View`] implementations. Wraps a `View` and hooks it
/// into layout, prepaint, and paint. Constructed via [`ViewElement::new`].
pub struct ViewElement<V: View> {
    view: Option<V>,
    entity_id: Option<EntityId>,
    cached_style: Option<StyleRefinement>,
}

impl<V: View> ViewElement<V> {
    /// Wrap a [`View`] as an element.
    pub fn new(view: V) -> Self {
        let entity_id = view.entity_id();
        ViewElement { entity_id, cached_style: None, view: Some(view) }
    }

    /// Crate-private: caching is only sound for entity-backed views, where [`Context::notify`] busts
    /// the cache; a stateless view's frozen subtree could never be invalidated.
    fn cached(mut self, style: StyleRefinement) -> Self {
        self.cached_style = Some(style);
        self
    }
}

impl<V: View> IntoElement for ViewElement<V> {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

struct ViewElementState {
    prepaint_range: Range<PrepaintStateIndex>,
    paint_range: Range<PaintIndex>,
    cache_key: ViewElementCacheKey,
    /// Ranges replay only in the next frame: a view inside a reused view isn't visited, so its
    /// ranges go stale while its state is carried along.
    frame_number: u64,
    /// The entities the view accessed while it was last drawn, in any phase,
    /// restored when its prepaint is reused so the window stays subscribed.
    accessed_entities: FxHashSet<EntityId>,
}

struct ViewElementCacheKey {
    bounds: Bounds<Pixels>,
    content_mask: ContentMask<Pixels>,
    text_style: TextStyle,
    opacity: f32,
}

impl<V: View> Element for ViewElement<V> {
    type RequestLayoutState = Option<AnyElement>;
    type PrepaintState = Option<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        self.entity_id.map(ElementId::View)
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        if let Some(entity_id) = self.entity_id {
            // Stateful path: create a reactive boundary.
            let view = &mut self.view;

            request_layout_view(entity_id, self.cached_style.as_ref(), window, cx, &mut |window, cx| {
                view.take().expect("view is rendered once").render(window, cx).into_any_element()
            })
        } else {
            // Stateless path: isolate subtree via type name (no entity identity).
            request_layout_component(type_name::<V>(), window, cx, &mut |window, cx| {
                self.view.take().expect("view is rendered once").render(window, cx).into_any_element()
            })
        }
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        element: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        if let Some(entity_id) = self.entity_id {
            // Stateful path.

            prepaint_view(entity_id, global_id, bounds, element, window, cx, &mut |window, cx| {
                self.view.take().expect("view is rendered once").render(window, cx).into_any_element()
            })
        } else {
            // Stateless path: just prepaint the element.
            Some(prepaint_component(type_name::<V>(), element, window, cx))
        }
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        element: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(entity_id) = self.entity_id {
            // Stateful path.
            paint_view(entity_id, self.cached_style.is_some(), global_id, element, window, cx);
        } else {
            // Stateless path: just paint the element.
            paint_component(type_name::<V>(), element, window, cx);
        }
    }
}

const CACHED_VIEW_PLACEHOLDER: &str = "cached-view";

#[inline(never)]
fn request_layout_view(
    entity_id: EntityId,
    cached_style: Option<&StyleRefinement>,
    window: &mut Window,
    cx: &mut App,
    render: &mut dyn FnMut(&mut Window, &mut App) -> AnyElement,
) -> (LayoutId, Option<AnyElement>) {
    window.with_rendered_view(entity_id, |window| {
        if let Some(style) = cached_style {
            let mut root_style = Style::default();
            root_style.refine(style);
            // Requested every frame under its own id path: layout nodes outlive a clean view only
            // under a path that requests nothing, and content is only requested when it renders.
            let layout_id =
                window.with_id(CACHED_VIEW_PLACEHOLDER, |window| window.request_layout(&root_style, None, cx));
            (layout_id, None)
        } else {
            let mut element = render(window, cx);
            let layout_id = element.request_layout(window, cx);
            (layout_id, Some(element))
        }
    })
}

#[inline(never)]
fn request_layout_component(
    name: &'static str,
    window: &mut Window,
    cx: &mut App,
    render: &mut dyn FnMut(&mut Window, &mut App) -> AnyElement,
) -> (LayoutId, Option<AnyElement>) {
    window.with_id(ElementId::from(name), |window| {
        let mut element = render(window, cx);
        let layout_id = element.request_layout(window, cx);
        (layout_id, Some(element))
    })
}

#[inline(never)]
fn prepaint_view(
    entity_id: EntityId,
    global_id: Option<&GlobalElementId>,
    bounds: Bounds<Pixels>,
    element: &mut Option<AnyElement>,
    window: &mut Window,
    cx: &mut App,
    render: &mut dyn FnMut(&mut Window, &mut App) -> AnyElement,
) -> Option<AnyElement> {
    window.set_view_id(entity_id);
    window.with_rendered_view(entity_id, |window| {
        if let Some(mut element) = element.take() {
            element.prepaint(window, cx);
            return Some(element);
        }

        window.with_element_state::<ViewElementState, _>(
            global_id.expect("views always have an id"),
            |element_state, window| {
                let content_mask = window.content_mask();
                let text_style = window.text_style();
                let opacity = window.element_opacity();

                // Opacity is compared by bits so that a NaN opacity still matches itself
                // and the view keeps using its cache.
                if let Some(mut element_state) = element_state
                    && element_state.cache_key.bounds == bounds
                    && element_state.cache_key.content_mask == content_mask
                    && element_state.cache_key.text_style == text_style
                    && element_state.cache_key.opacity.to_bits() == opacity.to_bits()
                    && !window.dirty_views.contains(&entity_id)
                    && !window.refreshing
                    && ranges_are_current(element_state.frame_number, window.frame_number)
                {
                    let prepaint_start = window.prepaint_index();
                    window.reuse_prepaint(element_state.prepaint_range.clone());
                    cx.entities.extend_accessed(element_state.accessed_entities.iter().copied());
                    let prepaint_end = window.prepaint_index();
                    element_state.prepaint_range = prepaint_start..prepaint_end;
                    element_state.frame_number = window.frame_number;

                    return (None, element_state);
                }

                let prepaint_start = window.prepaint_index();
                let (element, accessed_entities) = cx.detect_accessed_entities(|cx| {
                    let mut element = render(window, cx);
                    element.layout_as_root(Size::<AvailableSpace>::from(bounds.size), window, cx);
                    element.prepaint_at(bounds.origin, window, cx);
                    element
                });

                let prepaint_end = window.prepaint_index();

                (
                    Some(element),
                    ViewElementState {
                        accessed_entities,
                        prepaint_range: prepaint_start..prepaint_end,
                        paint_range: PaintIndex::default()..PaintIndex::default(),
                        cache_key: ViewElementCacheKey { bounds, content_mask, text_style, opacity },
                        frame_number: window.frame_number,
                    },
                )
            },
        )
    })
}

/// Whether ranges recorded in frame `recorded` index the frame before `current`.
const fn ranges_are_current(recorded: u64, current: u64) -> bool {
    recorded + 1 == current
}

#[inline(never)]
fn prepaint_component(
    name: &'static str,
    element: &mut Option<AnyElement>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    window.with_id(ElementId::from(name), |window| {
        element.as_mut().expect("element was rendered").prepaint(window, cx);
    });
    element.take().expect("element was rendered")
}

#[inline(never)]
fn paint_view(
    entity_id: EntityId,
    cached: bool,
    global_id: Option<&GlobalElementId>,
    element: &mut Option<AnyElement>,
    window: &mut Window,
    cx: &mut App,
) {
    window.with_rendered_view(entity_id, |window| {
        if cached {
            window.with_element_state::<ViewElementState, _>(
                global_id.expect("views always have an id"),
                |element_state, window| {
                    let mut element_state = element_state.expect("cached view has element state");

                    let paint_start = window.paint_index();
                    let opacity = window.element_opacity();

                    // An ancestor's hover/drag-over opacity depends on this frame's hit test, unknown in prepaint;
                    // the key records the opacity actually painted, and a mismatched replay redraws next frame.
                    if let Some(element) = element {
                        let ((), accessed_entities) = cx.detect_accessed_entities(|cx| element.paint(window, cx));
                        element_state.accessed_entities.extend(accessed_entities);
                        element_state.cache_key.opacity = opacity;
                    } else {
                        window.reuse_paint(element_state.paint_range.clone());
                        if element_state.cache_key.opacity.to_bits() != opacity.to_bits() {
                            window.request_animation_frame();
                        }
                    }

                    let paint_end = window.paint_index();
                    element_state.paint_range = paint_start..paint_end;

                    ((), element_state)
                },
            );
        } else {
            element.as_mut().expect("element was rendered").paint(window, cx);
        }
    });
}

#[inline(never)]
fn paint_component(name: &'static str, element: &mut Option<AnyElement>, window: &mut Window, cx: &mut App) {
    window.with_id(ElementId::Name(name.into()), |window| {
        element.as_mut().expect("element was rendered").paint(window, cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_are_current_only_in_the_next_frame() {
        assert!(ranges_are_current(4, 5));
        // Drawn again in the same frame (a discarded prepaint).
        assert!(!ranges_are_current(5, 5));
        // Skipped a frame inside a reused view.
        assert!(!ranges_are_current(3, 5));
    }
}
