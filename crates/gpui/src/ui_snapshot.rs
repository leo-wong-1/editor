//! Opt-in record of what each frame painted, read by `edctl`. Recorded during paint, so cached views
//! replay their entries with the rest of their paint output.

use std::any::TypeId;

use exception::Exception;
use image::RgbaImage;
use rustc_hash::FxHashMap;

use crate::App;
use crate::Bounds;
use crate::FocusHandle;
use crate::FocusId;
use crate::GlobalElementId;
use crate::Pixels;
use crate::Point;
use crate::SharedString;
use crate::Window;
use crate::px;

const MIN_READABLE_TEXT_HEIGHT: Pixels = px(6.);

/// An element with an id that takes mouse input or focus, as painted in the last frame.
#[derive(Clone, Debug)]
pub struct UiElement {
    /// The element's full id path.
    pub id: GlobalElementId,
    /// The visible part of the element, clipped by its content mask.
    pub bounds: Bounds<Pixels>,
    /// Whether the element has click listeners.
    pub clickable: bool,
    /// The focus handle the element tracks, if any.
    pub focus: Option<FocusId>,
}

/// A line of text painted in the last frame.
#[derive(Clone, Debug)]
pub struct UiText {
    /// The id path of the elements the text was painted under.
    pub id: GlobalElementId,
    /// The painted text.
    pub text: SharedString,
    /// The visible part of the line, clipped by its content mask.
    pub bounds: Bounds<Pixels>,
}

impl App {
    /// Start recording [`UiElement`]s and [`UiText`]s for every window frame.
    pub fn enable_ui_snapshots(&mut self) {
        self.ui_snapshots = true;
        for window in self.windows() {
            window.update(self, |_, window, _| window.refresh()).ok();
        }
    }

    /// Whether [`App::enable_ui_snapshots`] was called.
    pub const fn ui_snapshots_enabled(&self) -> bool {
        self.ui_snapshots
    }

    /// Registered observers per global type, sorted by name, to spot views that leave callbacks behind.
    pub fn global_observer_counts(&self) -> Vec<(String, usize)> {
        named_counts(self.global_observers.counts(), &self.global_type_names)
    }
}

/// Types observed before recording started have no name and show as their `TypeId`.
fn named_counts(counts: Vec<(TypeId, usize)>, names: &FxHashMap<TypeId, &'static str>) -> Vec<(String, usize)> {
    let mut named: Vec<_> = counts
        .into_iter()
        .map(|(type_id, count)| {
            (names.get(&type_id).map_or_else(|| format!("{type_id:?}"), |name| (*name).to_owned()), count)
        })
        .collect();
    named.sort_unstable();
    named
}

impl Window {
    /// Elements recorded in the last frame, in paint order.
    pub fn ui_elements(&self) -> &[UiElement] {
        &self.rendered_frame.ui_elements
    }

    /// Text recorded in the last frame, in paint order.
    pub fn ui_texts(&self) -> &[UiText] {
        &self.rendered_frame.ui_texts
    }

    /// The id of the focused element's focus handle.
    pub const fn focus_id(&self) -> Option<FocusId> {
        self.focus
    }

    /// Whether the window changed since its last frame was drawn.
    pub fn is_dirty(&self) -> bool {
        self.invalidator.is_dirty()
    }

    /// Whether something (an animation) asked for the next platform frame.
    pub fn wants_next_frame(&self) -> bool {
        !self.next_frame_callbacks.borrow().is_empty()
    }

    /// Draw a new frame now if the window is dirty. The platform presents it on its next frame.
    pub fn draw_if_dirty(&mut self, cx: &mut App) {
        if self.is_dirty() {
            self.draw(cx).clear(cx);
        }
    }

    /// Render the last frame to an image at device resolution.
    pub fn capture_image(&self) -> Result<RgbaImage, Exception> {
        self.platform_window.render_to_image(&self.rendered_frame.scene)
    }

    /// Record an element for [`Window::ui_elements`], for custom elements that
    /// take input. Call during paint, after checking [`App::ui_snapshots_enabled`].
    pub fn record_ui_element(
        &mut self,
        id: &GlobalElementId,
        bounds: Bounds<Pixels>,
        clickable: bool,
        focus: Option<&FocusHandle>,
    ) {
        let bounds = bounds.intersect(&self.content_mask().bounds);
        if bounds.is_empty() {
            return;
        }
        let focus = focus.map(|handle| handle.id);
        self.next_frame.ui_elements.push(UiElement { id: id.clone(), bounds, clickable, focus });
    }

    /// How many texts this frame has painted so far.
    pub(crate) const fn ui_text_count(&self) -> usize {
        self.next_frame.ui_texts.len()
    }

    /// The texts this frame painted from the `start`th on.
    pub(crate) fn ui_texts_since(&self, start: usize) -> Vec<UiText> {
        self.next_frame.ui_texts[start..].to_vec()
    }

    /// Adds `texts` again, moved by `offset` and clipped to `mask`.
    pub(crate) fn replay_ui_texts(&mut self, texts: &[UiText], offset: Point<Pixels>, mask: &Bounds<Pixels>) {
        self.next_frame.ui_texts.extend(texts.iter().filter_map(|text| {
            let bounds = replayed_text_bounds(text.bounds, offset, mask)?;
            Some(UiText { id: text.id.clone(), text: text.text.clone(), bounds })
        }));
    }

    pub(crate) fn record_ui_text(&mut self, text: &SharedString, bounds: Bounds<Pixels>) {
        let bounds = bounds.intersect(&self.content_mask().bounds);
        // Text this small (e.g. the editor minimap) is not readable, so it is not content.
        if bounds.is_empty() || bounds.size.height < MIN_READABLE_TEXT_HEIGHT || text.trim().is_empty() {
            return;
        }
        let id = self.element_id_stack.global_id();
        self.next_frame.ui_texts.push(UiText { id, text: text.clone(), bounds });
    }
}

/// Where text recorded at `bounds` counts as content once moved by `offset`
/// and clipped to `mask`, by the same rule as [`Window::record_ui_text`].
fn replayed_text_bounds(
    bounds: Bounds<Pixels>,
    offset: Point<Pixels>,
    mask: &Bounds<Pixels>,
) -> Option<Bounds<Pixels>> {
    let bounds = (bounds + offset).intersect(mask);
    (!bounds.is_empty() && bounds.size.height >= MIN_READABLE_TEXT_HEIGHT).then_some(bounds)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::point;
    use crate::size;

    #[test]
    fn named_counts_sorts_and_falls_back_to_type_id() {
        struct Known;
        struct Unknown;
        let names = FxHashMap::from_iter([(TypeId::of::<Known>(), "b::Known")]);
        let counts = named_counts(vec![(TypeId::of::<Known>(), 2), (TypeId::of::<Unknown>(), 1)], &names);
        assert_eq!(counts[0], (format!("{:?}", TypeId::of::<Unknown>()), 1));
        assert_eq!(counts[1], ("b::Known".to_owned(), 2));
    }

    #[test]
    fn replayed_text_bounds_drops_unreadable_slivers() {
        let mask = Bounds::new(point(px(0.), px(0.)), size(px(100.), px(100.)));
        let row = Bounds::new(point(px(10.), px(40.)), size(px(50.), px(20.)));
        let replayed = |y: f32| replayed_text_bounds(row, point(px(0.), px(y)), &mask);
        assert_eq!(replayed(20.), Some(row + point(px(0.), px(20.))));
        // 12 px stay inside the mask.
        assert_eq!(replayed(48.).map(|bounds| bounds.size.height), Some(px(12.)));
        assert_eq!(replayed(56.), None, "a 4 px sliver");
        assert_eq!(replayed(80.), None, "outside the mask");
    }
}
