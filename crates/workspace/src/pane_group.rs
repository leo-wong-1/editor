use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use gpui::AnyView;
use gpui::AnyWeakView;
use gpui::App;
use gpui::Axis;
use gpui::Bounds;
use gpui::Element as _;
use gpui::Entity;
use gpui::FluentBuilder as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::Point;
use gpui::StyleRefinement;
use gpui::Styled as _;
use gpui::WeakEntity;
use gpui::Window;
use gpui::div;
use gpui::px;
use parking_lot::Mutex;
use ui::StyledExt as _;

use crate::Pane;
use crate::Workspace;
use crate::pane::SplitDirection;
use crate::pane_group::element::pane_axis;
use crate::pane_motion;
use crate::pane_motion::PaneMotion;

const HANDLE_HITBOX_SIZE: f32 = 4.0;
const HORIZONTAL_MIN_SIZE: f32 = 80.;
const VERTICAL_MIN_SIZE: f32 = 100.;

/// One or many panes, arranged in a horizontal or vertical axis due to a split.
/// Panes have all their tabs and capabilities preserved, and can be split again or resized.
/// Single-pane group is a regular pane.
#[derive(Clone)]
pub struct PaneGroup {
    pub(crate) root: Member,
    /// Split/close/move animation state for this group's panes.
    motion: Rc<RefCell<PaneMotion>>,
    backdrop: PaneBackdrop,
}

/// What shows between this group's cards, so the motion overlay can paint it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PaneBackdrop {
    /// The window background (center, Terminal and Git History modes).
    #[default]
    Window,
    /// A dock panel's background (the terminal panel).
    Panel,
}

struct PaneRenderResult {
    element: gpui::AnyElement,
    contains_active_pane: bool,
}

impl PaneGroup {
    pub(crate) fn with_root(root: Member) -> Self {
        Self { root, motion: Rc::default(), backdrop: PaneBackdrop::Window }
    }

    pub fn new(pane: Entity<Pane>) -> Self {
        Self::with_root(Member::Pane(pane))
    }

    /// The next frame snaps instead of animating whatever changed while hidden.
    pub(crate) fn snap_motion(&self) {
        self.motion.borrow_mut().snap_next();
    }

    pub const fn set_backdrop(&mut self, backdrop: PaneBackdrop) {
        self.backdrop = backdrop;
    }

    pub fn split(&mut self, old_pane: &Entity<Pane>, new_pane: &Entity<Pane>, direction: SplitDirection) {
        let found = match &mut self.root {
            Member::Pane(pane) => {
                if pane == old_pane {
                    self.root = Member::new_axis(old_pane.clone(), new_pane.clone(), direction);
                    true
                } else {
                    false
                }
            }
            Member::Axis(axis) => axis.split(old_pane, new_pane, direction),
        };

        // If the pane wasn't found, fall back to splitting the first pane in the tree.
        if !found {
            let first_pane = self.root.first_pane();
            match &mut self.root {
                Member::Pane(_) => {
                    self.root = Member::new_axis(first_pane, new_pane.clone(), direction);
                }
                Member::Axis(axis) => {
                    axis.split(&first_pane, new_pane, direction);
                }
            }
        }
    }

    fn bounding_box_for_pane(&self, pane: &Entity<Pane>) -> Option<Bounds<Pixels>> {
        match &self.root {
            Member::Pane(_) => None,
            Member::Axis(axis) => axis.bounding_box_for_pane(pane),
        }
    }

    fn pane_at_pixel_position(&self, coordinate: Point<Pixels>) -> Option<&Entity<Pane>> {
        match &self.root {
            Member::Pane(pane) => Some(pane),
            Member::Axis(axis) => axis.pane_at_pixel_position(coordinate),
        }
    }

    /// Moves active pane to span the entire border in the given direction,
    /// similar to Vim ctrl+w shift-[hjkl] motion.
    ///
    /// Returns:
    /// - Ok(true) if it found and moved a pane
    /// - Ok(false) if it found but did not move the pane
    /// - Err(_) if it did not find the pane
    pub fn move_to_border(&mut self, active_pane: &Entity<Pane>, direction: SplitDirection) -> Result<bool> {
        if let Some(pane) = self.find_pane_at_border(direction)
            && pane == active_pane
        {
            return Ok(false);
        }

        if !self.remove(active_pane)? {
            return Ok(false);
        }

        if let Member::Axis(root) = &mut self.root
            && direction.axis() == root.axis
        {
            let idx = if direction.increasing() { root.members.len() } else { 0 };
            root.insert_pane(idx, active_pane);
            return Ok(true);
        }

        let members = if direction.increasing() {
            vec![self.root.clone(), Member::Pane(active_pane.clone())]
        } else {
            vec![Member::Pane(active_pane.clone()), self.root.clone()]
        };
        self.root = Member::Axis(PaneAxis::new(direction.axis(), members));
        Ok(true)
    }

    fn find_pane_at_border(&self, direction: SplitDirection) -> Option<&Entity<Pane>> {
        match &self.root {
            Member::Pane(pane) => Some(pane),
            Member::Axis(axis) => axis.find_pane_at_border(direction),
        }
    }

    /// Returns:
    /// - Ok(true) if it found and removed a pane
    /// - Ok(false) if it found but did not remove the pane
    /// - Err(_) if it did not find the pane
    pub fn remove(&mut self, pane: &Entity<Pane>) -> Result<bool> {
        match &mut self.root {
            Member::Pane(_) => Ok(false),
            Member::Axis(axis) => {
                if let Some(last_pane) = axis.remove(pane)? {
                    self.root = last_pane;
                }
                Ok(true)
            }
        }
    }

    pub(crate) fn reset_pane_sizes(&mut self) {
        match &mut self.root {
            Member::Pane(_) => {}
            Member::Axis(axis) => {
                axis.reset_pane_sizes();
            }
        }
    }

    pub fn swap(&mut self, from: &Entity<Pane>, to: &Entity<Pane>) {
        match &mut self.root {
            Member::Pane(_) => {}
            Member::Axis(axis) => axis.swap(from, to),
        }
    }

    /// Renders `pane` zoomed in place of the group, through the group's motion so
    /// zooming in and out animates.
    pub(crate) fn render_zoomed(&self, pane: &Entity<Pane>, cx: &App) -> impl IntoElement {
        div()
            .relative()
            .flex()
            .flex_1()
            .size_full()
            .child(pane.clone())
            .child(pane_motion::record_bounds(
                Rc::clone(&self.motion),
                pane.entity_id(),
                pane.read(cx).tab_strip_height(cx),
            ))
            .child(pane_motion::render_overlay(Rc::clone(&self.motion), self.backdrop_color(), true))
    }

    fn backdrop_color(&self) -> gpui::Hsla {
        match self.backdrop {
            PaneBackdrop::Window => theme::theme().colors().background,
            PaneBackdrop::Panel => theme::theme().colors().panel_background,
        }
    }

    pub fn render(
        &self,
        zoomed: Option<&AnyWeakView>,
        maximized: Option<&WeakEntity<Pane>>,
        render_cx: &PaneRenderContext,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let backdrop = self.backdrop_color();
        div()
            .relative()
            .flex()
            .flex_1()
            .size_full()
            .child(self.root.render(0, zoomed, maximized, render_cx, &self.motion, window, cx).element)
            .child(pane_motion::render_overlay(Rc::clone(&self.motion), backdrop, false))
    }

    pub fn panes(&self) -> Vec<&Entity<Pane>> {
        let mut panes = Vec::new();
        self.root.collect_panes(&mut panes);
        panes
    }

    pub fn first_pane(&self) -> Entity<Pane> {
        self.root.first_pane()
    }

    /// Panes whose tab bars sit along the top edge of the group.
    pub(crate) fn top_row_panes(&self) -> Vec<&Entity<Pane>> {
        let mut panes = Vec::new();
        self.root.collect_top_row_panes(&mut panes);
        panes
    }

    pub(crate) fn last_pane(&self) -> Entity<Pane> {
        self.root.last_pane()
    }

    pub fn find_pane_in_direction(
        &mut self,
        active_pane: &Entity<Pane>,
        direction: SplitDirection,
        cx: &App,
    ) -> Option<&Entity<Pane>> {
        let bounding_box = self.bounding_box_for_pane(active_pane)?;
        let cursor = active_pane.read(cx).pixel_position_of_cursor(cx);
        let center = match cursor {
            Some(cursor) if bounding_box.contains(&cursor) => cursor,
            _ => bounding_box.center(),
        };

        self.pane_at_pixel_position(neighbor_probe(bounding_box, center, direction))
    }
}

/// A point just inside the pane next to `bounds` in `direction`, level with
/// `center`. Split panes are cards `CARD_GAP` apart, so the probe crosses the gap.
fn neighbor_probe(bounds: Bounds<Pixels>, center: Point<Pixels>, direction: SplitDirection) -> Point<Pixels> {
    let distance_to_next = ui::utils::CARD_GAP + px(HANDLE_HITBOX_SIZE);
    match direction {
        SplitDirection::Left => Point::new(bounds.left() - distance_to_next, center.y),
        SplitDirection::Right => Point::new(bounds.right() + distance_to_next, center.y),
        SplitDirection::Up => Point::new(center.x, bounds.top() - distance_to_next),
        SplitDirection::Down => Point::new(center.x, bounds.bottom() + distance_to_next),
    }
}

/// Whether member `index` of a split along `axis` touches the split's top edge:
/// every column of a side-by-side split does, only the first row of a stack.
fn member_reaches_top(axis: Axis, index: usize) -> bool {
    axis == Axis::Horizontal || index == 0
}

#[derive(Debug, Clone)]
pub(crate) enum Member {
    Axis(PaneAxis),
    Pane(Entity<Pane>),
}

impl Member {
    fn new_axis(old_pane: Entity<Pane>, new_pane: Entity<Pane>, direction: SplitDirection) -> Self {
        use Axis::Horizontal;
        use Axis::Vertical;
        use SplitDirection::Down;
        use SplitDirection::Left;
        use SplitDirection::Right;
        use SplitDirection::Up;

        let axis = match direction {
            Up | Down => Vertical,
            Left | Right => Horizontal,
        };

        let members = match direction {
            Up | Left => vec![Member::Pane(new_pane), Member::Pane(old_pane)],
            Down | Right => vec![Member::Pane(old_pane), Member::Pane(new_pane)],
        };

        Member::Axis(PaneAxis::new(axis, members))
    }

    fn first_pane(&self) -> Entity<Pane> {
        match self {
            Member::Axis(axis) => axis.members[0].first_pane(),
            Member::Pane(pane) => pane.clone(),
        }
    }

    fn last_pane(&self) -> Entity<Pane> {
        match self {
            Member::Axis(axis) => axis.members.last().expect("pane axis is never empty").last_pane(),
            Member::Pane(pane) => pane.clone(),
        }
    }

    fn render(
        &self,
        basis: usize,
        zoomed: Option<&AnyWeakView>,
        maximized: Option<&WeakEntity<Pane>>,
        render_cx: &PaneRenderContext,
        motion: &Rc<RefCell<PaneMotion>>,
        window: &mut Window,
        cx: &mut App,
    ) -> PaneRenderResult {
        match self {
            Member::Pane(pane) => {
                if zoomed == Some(&pane.downgrade().into()) {
                    return PaneRenderResult { element: div().into_any(), contains_active_pane: false };
                }

                let is_maximized = if let Some(maximized) = maximized {
                    if maximized.upgrade().as_ref() != Some(pane) {
                        return PaneRenderResult { element: div().into_any(), contains_active_pane: false };
                    }
                    true
                } else {
                    false
                };

                let is_active = pane == render_cx.active_pane;

                let pane = div()
                    .relative()
                    .size_full()
                    .when(is_maximized, |this| {
                        this.bg(theme::theme().colors().background)
                            .border_1()
                            .border_color(theme::theme().colors().border)
                            .shadow_lg()
                            .overflow_hidden()
                    })
                    .child(AnyView::from(pane.clone()).cached(StyleRefinement::default().v_flex().size_full()))
                    .child(pane_motion::record_bounds(
                        Rc::clone(motion),
                        pane.entity_id(),
                        pane.read(cx).tab_strip_height(cx),
                    ));

                PaneRenderResult {
                    element: div()
                        .relative()
                        .flex_1()
                        .size_full()
                        .when(is_maximized, gpui::Styled::p_2)
                        .child(pane)
                        .into_any(),
                    contains_active_pane: is_active,
                }
            }
            Member::Axis(axis) => axis.render(basis + 1, zoomed, maximized, render_cx, motion, window, cx),
        }
    }

    pub(crate) fn contains_pane(&self, needle: &Entity<Pane>) -> bool {
        match self {
            Member::Pane(pane) => pane == needle,
            Member::Axis(axis) => axis.members.iter().any(|member| member.contains_pane(needle)),
        }
    }

    fn collect_top_row_panes<'a>(&'a self, panes: &mut Vec<&'a Entity<Pane>>) {
        match self {
            Member::Axis(axis) => {
                for (index, member) in axis.members.iter().enumerate() {
                    if member_reaches_top(axis.axis, index) {
                        member.collect_top_row_panes(panes);
                    }
                }
            }
            Member::Pane(pane) => panes.push(pane),
        }
    }

    fn collect_panes<'a>(&'a self, panes: &mut Vec<&'a Entity<Pane>>) {
        match self {
            Member::Axis(axis) => {
                for member in &axis.members {
                    member.collect_panes(panes);
                }
            }
            Member::Pane(pane) => panes.push(pane),
        }
    }
}

/// What rendering a pane tree needs from its workspace.
#[derive(Clone, Copy)]
pub struct PaneRenderContext<'a> {
    pub active_pane: &'a Entity<Pane>,
    pub workspace: &'a WeakEntity<Workspace>,
}

#[derive(Debug, Clone)]
pub(crate) struct PaneAxis {
    pub(crate) axis: Axis,
    pub(crate) members: Vec<Member>,
    pub(crate) flexes: Arc<Mutex<Vec<f32>>>,
    pub(crate) bounding_boxes: Arc<Mutex<Vec<Option<Bounds<Pixels>>>>>,
}

impl PaneAxis {
    fn new(axis: Axis, members: Vec<Member>) -> Self {
        let flexes = Arc::new(Mutex::new(vec![1.; members.len()]));
        let bounding_boxes = Arc::new(Mutex::new(vec![None; members.len()]));
        Self { axis, members, flexes, bounding_boxes }
    }

    pub(crate) fn load(axis: Axis, members: Vec<Member>, flexes: Option<Vec<f32>>) -> Self {
        let mut flexes = flexes.unwrap_or_else(|| vec![1.; members.len()]);
        if flexes.len() != members.len() || (flexes.iter().copied().sum::<f32>() - flexes.len() as f32).abs() >= 0.001 {
            flexes = vec![1.; members.len()];
        }

        let flexes = Arc::new(Mutex::new(flexes));
        let bounding_boxes = Arc::new(Mutex::new(vec![None; members.len()]));
        Self { axis, members, flexes, bounding_boxes }
    }

    fn split(&mut self, old_pane: &Entity<Pane>, new_pane: &Entity<Pane>, direction: SplitDirection) -> bool {
        for (mut idx, member) in self.members.iter_mut().enumerate() {
            match member {
                Member::Axis(axis) => {
                    if axis.split(old_pane, new_pane, direction) {
                        return true;
                    }
                }
                Member::Pane(pane) => {
                    if pane == old_pane {
                        if direction.axis() == self.axis {
                            if direction.increasing() {
                                idx += 1;
                            }
                            self.insert_pane(idx, new_pane);
                        } else {
                            *member = Member::new_axis(old_pane.clone(), new_pane.clone(), direction);
                        }
                        return true;
                    }
                }
            }
        }
        false
    }

    fn insert_pane(&mut self, idx: usize, new_pane: &Entity<Pane>) {
        self.members.insert(idx, Member::Pane(new_pane.clone()));
        *self.flexes.lock() = vec![1.; self.members.len()];
    }

    fn find_pane_at_border(&self, direction: SplitDirection) -> Option<&Entity<Pane>> {
        if self.axis != direction.axis() {
            return None;
        }
        let member = if direction.increasing() { self.members.last() } else { self.members.first() };
        let e = member?;
        match e {
            Member::Pane(pane) => Some(pane),
            Member::Axis(_) => None,
        }
    }

    fn remove(&mut self, pane_to_remove: &Entity<Pane>) -> Result<Option<Member>> {
        let mut found_pane = false;
        let mut remove_member = None;
        for (idx, member) in self.members.iter_mut().enumerate() {
            match member {
                Member::Axis(axis) => {
                    if let Ok(last_pane) = axis.remove(pane_to_remove) {
                        if let Some(last_pane) = last_pane {
                            *member = last_pane;
                        }
                        found_pane = true;
                        break;
                    }
                }
                Member::Pane(pane) => {
                    if pane == pane_to_remove {
                        found_pane = true;
                        remove_member = Some(idx);
                        break;
                    }
                }
            }
        }

        if found_pane {
            if let Some(idx) = remove_member {
                self.members.remove(idx);
                *self.flexes.lock() = vec![1.; self.members.len()];
            }

            if self.members.len() == 1 {
                let result = self.members.pop();
                *self.flexes.lock() = vec![1.; self.members.len()];
                Ok(result)
            } else {
                Ok(None)
            }
        } else {
            anyhow::bail!("Pane not found");
        }
    }

    fn reset_pane_sizes(&self) {
        *self.flexes.lock() = vec![1.; self.members.len()];
        for member in &self.members {
            if let Member::Axis(axis) = member {
                axis.reset_pane_sizes();
            }
        }
    }

    fn swap(&mut self, from: &Entity<Pane>, to: &Entity<Pane>) {
        for member in &mut self.members {
            match member {
                Member::Axis(axis) => axis.swap(from, to),
                Member::Pane(pane) => {
                    if pane == from {
                        *member = Member::Pane(to.clone());
                    } else if pane == to {
                        *member = Member::Pane(from.clone());
                    }
                }
            }
        }
    }

    fn bounding_box_for_pane(&self, pane: &Entity<Pane>) -> Option<Bounds<Pixels>> {
        for (idx, member) in self.members.iter().enumerate() {
            match member {
                Member::Pane(found) => {
                    if pane == found {
                        return self.bounding_boxes.lock()[idx];
                    }
                }
                Member::Axis(axis) => {
                    if let Some(rect) = axis.bounding_box_for_pane(pane) {
                        return Some(rect);
                    }
                }
            }
        }
        None
    }

    fn pane_at_pixel_position(&self, coordinate: Point<Pixels>) -> Option<&Entity<Pane>> {
        let bounding_boxes = self.bounding_boxes.lock();

        for (idx, member) in self.members.iter().enumerate() {
            if let Some(coordinates) = bounding_boxes[idx]
                && coordinates.contains(&coordinate)
            {
                return match member {
                    Member::Pane(found) => Some(found),
                    Member::Axis(axis) => axis.pane_at_pixel_position(coordinate),
                };
            }
        }
        None
    }

    fn render(
        &self,
        basis: usize,
        zoomed: Option<&AnyWeakView>,
        maximized: Option<&WeakEntity<Pane>>,
        render_cx: &PaneRenderContext,
        motion: &Rc<RefCell<PaneMotion>>,
        window: &mut Window,
        cx: &mut App,
    ) -> PaneRenderResult {
        if let Some(maximized) = maximized
            && let Some(maximized_pane) = maximized.upgrade()
        {
            for member in &self.members {
                if member.contains_pane(&maximized_pane) {
                    return member.render(basis, zoomed, Some(maximized), render_cx, motion, window, cx);
                }
            }
        }

        let mut active_pane_ix = None;
        let mut contains_active_pane = false;
        let mut leaf_panes = vec![None; self.members.len()];

        let rendered_children = self
            .members
            .iter()
            .enumerate()
            .map(|(ix, member)| {
                match member {
                    Member::Pane(pane) => {
                        leaf_panes[ix] = Some(pane.clone());
                        if pane == render_cx.active_pane {
                            active_pane_ix = pane.read(cx).has_focus(window, cx).then_some(ix);
                            contains_active_pane = true;
                        }
                    }
                    Member::Axis(_) => {}
                }

                let result = member.render((basis + ix) * 10, zoomed, None, render_cx, motion, window, cx);
                if result.contains_active_pane {
                    contains_active_pane = true;
                }
                result.element.into_any_element()
            })
            .collect::<Vec<_>>();

        let element = pane_axis(
            self.axis,
            basis,
            Arc::clone(&self.flexes),
            Arc::clone(&self.bounding_boxes),
            render_cx.workspace.clone(),
        )
        .with_leaf_panes(leaf_panes)
        .children(rendered_children)
        .with_active_pane(active_pane_ix)
        .into_any_element();

        PaneRenderResult { element, contains_active_pane }
    }
}

mod element {
    use std::cell::RefCell;
    use std::iter;
    use std::mem;
    use std::rc::Rc;
    use std::sync::Arc;

    use gpui::Along as _;
    use gpui::AnyElement;
    use gpui::App;
    use gpui::Axis;
    use gpui::Bounds;
    use gpui::CursorStyle;
    use gpui::Element;
    use gpui::ElementId;
    use gpui::Entity;
    use gpui::GlobalElementId;
    use gpui::Hitbox;
    use gpui::HitboxBehavior;
    use gpui::IntoElement;
    use gpui::MouseDownEvent;
    use gpui::MouseMoveEvent;
    use gpui::MouseUpEvent;
    use gpui::ParentElement;
    use gpui::Pixels;
    use gpui::Point;
    use gpui::Size;
    use gpui::Style;
    use gpui::WeakEntity;
    use gpui::Window;
    use gpui::px;
    use gpui::relative;
    use gpui::size;
    use gpui_util::ResultExt as _;
    use parking_lot::Mutex;
    use smallvec::SmallVec;

    use super::HANDLE_HITBOX_SIZE;
    use super::HORIZONTAL_MIN_SIZE;
    use super::VERTICAL_MIN_SIZE;
    use crate::Pane;
    use crate::Workspace;

    /// Opacity of the overlay that dims inactive split panes.
    const INACTIVE_PANE_OPACITY: f32 = 0.7;

    /// Split panes are separate cards, with the chrome showing through the gap between them.
    const GAP: Pixels = ui::utils::CARD_GAP;

    /// The space shared out between the children, excluding the gaps between them.
    fn children_size(bounds_size: Size<Pixels>, axis: Axis, len: usize) -> Size<Pixels> {
        bounds_size.apply_along(axis, |size| (size - GAP * len.saturating_sub(1) as f32).max(px(0.)))
    }

    pub(super) fn pane_axis(
        axis: Axis,
        basis: usize,
        flexes: Arc<Mutex<Vec<f32>>>,
        bounding_boxes: Arc<Mutex<Vec<Option<Bounds<Pixels>>>>>,
        workspace: WeakEntity<Workspace>,
    ) -> PaneAxisElement {
        PaneAxisElement {
            axis,
            basis,
            flexes,
            bounding_boxes,
            children: SmallVec::new(),
            active_pane_ix: None,
            workspace,
            leaf_panes: Vec::new(),
        }
    }

    pub(super) struct PaneAxisElement {
        axis: Axis,
        basis: usize,
        /// Equivalent to ColumnWidths (but in terms of flexes instead of percentages)
        /// For example, flexes "1.33, 1, 1", instead of "40%, 30%, 30%".
        flexes: Arc<Mutex<Vec<f32>>>,
        bounding_boxes: Arc<Mutex<Vec<Option<Bounds<Pixels>>>>>,
        children: SmallVec<[AnyElement; 2]>,
        active_pane_ix: Option<usize>,
        workspace: WeakEntity<Workspace>,
        // The pane of each child that is a leaf (Member::Pane), `None` for axes (Member::Axis)
        leaf_panes: Vec<Option<Entity<Pane>>>,
    }

    pub(super) struct PaneAxisLayout {
        dragged_handle: Rc<RefCell<Option<usize>>>,
        children: Vec<PaneAxisChildLayout>,
    }

    struct PaneAxisChildLayout {
        bounds: Bounds<Pixels>,
        element: AnyElement,
        handle: Option<PaneAxisHandleLayout>,
        /// For a leaf pane, its card: the pane's bounds below its tab bar.
        card_bounds: Option<Bounds<Pixels>>,
    }

    struct PaneAxisHandleLayout {
        hitbox: Hitbox,
    }

    impl PaneAxisElement {
        pub(super) const fn with_active_pane(mut self, active_pane_ix: Option<usize>) -> Self {
            self.active_pane_ix = active_pane_ix;
            self
        }

        pub(super) fn with_leaf_panes(mut self, leaf_panes: Vec<Option<Entity<Pane>>>) -> Self {
            self.leaf_panes = leaf_panes;
            self
        }

        fn compute_resize(
            flexes: &Arc<Mutex<Vec<f32>>>,
            e: &MouseMoveEvent,
            ix: usize,
            axis: Axis,
            child_start: Point<Pixels>,
            container_size: Size<Pixels>,
            workspace: WeakEntity<Workspace>,
            window: &mut Window,
            cx: &mut App,
        ) {
            let min_size = match axis {
                Axis::Horizontal => px(HORIZONTAL_MIN_SIZE),
                Axis::Vertical => px(VERTICAL_MIN_SIZE),
            };
            let mut flexes = flexes.lock();

            // Math to convert a flex value to a pixel value
            let size = move |ix, flexes: &[f32]| container_size.along(axis) * (flexes[ix] / flexes.len() as f32);

            // Don't allow resizing to less than the minimum size, if elements are already too small
            if min_size - px(1.) > size(ix, flexes.as_slice()) {
                return;
            }

            // This is basically a "bucket" of pixel changes that need to be applied in response to this
            // mouse event. Probably a small, fractional number like 0.5 or 1.5 pixels
            let mut proposed_current_pixel_change =
                (e.position - child_start).along(axis) - size(ix, flexes.as_slice());

            // This takes a pixel change, and computes the flex changes that correspond to this pixel change
            // as well as the next one, for some reason
            let flex_changes = |pixel_dx, target_ix: usize, next: isize, flexes: &[f32]| {
                let flex_change = pixel_dx / container_size.along(axis);
                let current_target_flex = flexes[target_ix] + flex_change;
                let next_target_flex = flexes[(target_ix.cast_signed() + next) as usize] - flex_change;
                (current_target_flex, next_target_flex)
            };

            // Generate the list of flex successors, from the current index.
            // If you're dragging column 3 forward, out of 6 columns, then this code will produce [4, 5, 6]
            // If you're dragging column 3 backward, out of 6 columns, then this code will produce [2, 1, 0]
            let mut successors = iter::from_fn({
                let forward = proposed_current_pixel_change > px(0.);
                let mut ix_offset = 0;
                let len = flexes.len();
                move || {
                    let result = if forward {
                        (ix + 1 + ix_offset < len).then(|| ix + ix_offset)
                    } else {
                        (ix.cast_signed() - ix_offset.cast_signed() >= 0).then(|| ix - ix_offset)
                    };

                    ix_offset += 1;

                    result
                }
            });

            // Now actually loop over these, and empty our bucket of pixel changes
            while proposed_current_pixel_change.abs() > px(0.) {
                let Some(current_ix) = successors.next() else {
                    break;
                };

                let next_target_size =
                    Pixels::max(size(current_ix + 1, flexes.as_slice()) - proposed_current_pixel_change, min_size);

                let current_target_size = Pixels::max(
                    size(current_ix, flexes.as_slice()) + size(current_ix + 1, flexes.as_slice()) - next_target_size,
                    min_size,
                );

                let current_pixel_change = current_target_size - size(current_ix, flexes.as_slice());

                let (current_target_flex, next_target_flex) =
                    flex_changes(current_pixel_change, current_ix, 1, flexes.as_slice());

                flexes[current_ix] = current_target_flex;
                flexes[current_ix + 1] = next_target_flex;

                proposed_current_pixel_change -= current_pixel_change;
            }

            workspace.update(cx, |this, cx| this.serialize_workspace(window, cx)).log_err();
            cx.stop_propagation();
            window.refresh();
        }

        fn layout_handle(
            axis: Axis,
            pane_bounds: Bounds<Pixels>,
            window: &mut Window,
            _cx: &mut App,
        ) -> PaneAxisHandleLayout {
            // The handle covers the gap after the pane, plus a little either side.
            let handle_size = GAP + px(HANDLE_HITBOX_SIZE);
            let handle_bounds = Bounds {
                origin: pane_bounds
                    .origin
                    .apply_along(axis, |origin| origin + pane_bounds.size.along(axis) - px(HANDLE_HITBOX_SIZE / 2.)),
                size: pane_bounds.size.apply_along(axis, |_| handle_size),
            };

            PaneAxisHandleLayout { hitbox: window.insert_hitbox(handle_bounds, HitboxBehavior::BlockMouse) }
        }
    }

    impl IntoElement for PaneAxisElement {
        type Element = Self;

        fn into_element(self) -> Self::Element {
            self
        }
    }

    impl Element for PaneAxisElement {
        type RequestLayoutState = ();
        type PrepaintState = PaneAxisLayout;

        fn id(&self) -> Option<ElementId> {
            Some(self.basis.into())
        }

        fn request_layout(
            &mut self,
            _global_id: Option<&GlobalElementId>,
            window: &mut Window,
            cx: &mut App,
        ) -> (gpui::LayoutId, Self::RequestLayoutState) {
            let style = Style {
                flex_grow: 1.,
                flex_shrink: 1.,
                flex_basis: relative(0.).into(),
                size: size(relative(1.).into(), relative(1.).into()),
                ..Style::default()
            };
            (window.request_layout(style, None, cx), ())
        }

        fn prepaint(
            &mut self,
            global_id: Option<&GlobalElementId>,
            bounds: Bounds<Pixels>,
            _state: &mut Self::RequestLayoutState,
            window: &mut Window,
            cx: &mut App,
        ) -> PaneAxisLayout {
            let dragged_handle = window.with_element_state::<Rc<RefCell<Option<usize>>>, _>(
                global_id.expect("pane axis element has an id"),
                |state, _cx| {
                    let state = state.unwrap_or_else(|| Rc::new(RefCell::new(None)));
                    (Rc::clone(&state), state)
                },
            );
            let flexes = self.flexes.lock().clone();
            let len = self.children.len();

            let total_flex = len as f32;

            let mut origin = bounds.origin;
            let space_per_flex = children_size(bounds.size, self.axis, len).along(self.axis) / total_flex;

            let mut bounding_boxes = self.bounding_boxes.lock();
            bounding_boxes.clear();

            let mut layout = PaneAxisLayout { dragged_handle, children: Vec::new() };
            for (ix, mut child) in mem::take(&mut self.children).into_iter().enumerate() {
                let child_flex = flexes[ix];

                let child_size = bounds.size.apply_along(self.axis, |_| space_per_flex * child_flex).map(|d| d.round());

                let child_bounds = Bounds { origin, size: child_size };

                bounding_boxes.push(Some(child_bounds));
                child.layout_as_root(child_size.into(), window, cx);
                child.prepaint_at(origin, window, cx);

                origin = origin.apply_along(self.axis, |val| val + child_size.along(self.axis) + GAP);

                // Read after prepaint, so the pane has rendered this frame.
                let card_bounds = self.leaf_panes.get(ix).and_then(Option::as_ref).map(|pane| {
                    let mut card_bounds = child_bounds;
                    let tab_strip_height = pane.read(cx).tab_strip_height(cx);
                    card_bounds.origin.y += tab_strip_height;
                    card_bounds.size.height = (card_bounds.size.height - tab_strip_height).max(px(0.));
                    card_bounds
                });

                layout.children.push(PaneAxisChildLayout {
                    bounds: child_bounds,
                    element: child,
                    handle: None,
                    card_bounds,
                });
            }

            for (ix, child_layout) in layout.children.iter_mut().enumerate() {
                if ix < len - 1 {
                    child_layout.handle = Some(Self::layout_handle(self.axis, child_layout.bounds, window, cx));
                }
            }

            layout
        }

        fn paint(
            &mut self,
            _id: Option<&GlobalElementId>,
            bounds: Bounds<Pixels>,
            (): &mut Self::RequestLayoutState,
            layout: &mut Self::PrepaintState,
            window: &mut Window,
            cx: &mut App,
        ) {
            for child in &mut layout.children {
                child.element.paint(window, cx);
            }

            let mut overlay_background = theme::theme().colors().editor_background;
            overlay_background.fade_out(INACTIVE_PANE_OPACITY);

            let len = layout.children.len();
            for (ix, child) in &mut layout.children.iter_mut().enumerate() {
                // Only the card is dimmed / outlined, not the tab bar on the chrome above it.
                if let Some(card_bounds) = child.card_bounds
                    && self.active_pane_ix != Some(ix)
                {
                    window.paint_quad(gpui::fill(card_bounds, overlay_background).corner_radii(crate::CARD_RADIUS));
                }

                if let Some(handle) = child.handle.as_mut() {
                    let cursor_style = match self.axis {
                        Axis::Vertical => CursorStyle::ResizeRow,
                        Axis::Horizontal => CursorStyle::ResizeColumn,
                    };

                    if layout.dragged_handle.borrow().is_some_and(|dragged_ix| dragged_ix == ix) {
                        window.set_window_cursor_style(cursor_style);
                    } else {
                        window.set_cursor_style(cursor_style, &handle.hitbox);
                    }

                    window.on_mouse_event({
                        let dragged_handle = Rc::clone(&layout.dragged_handle);
                        let flexes = Arc::clone(&self.flexes);
                        let workspace = self.workspace.clone();
                        let handle_hitbox = handle.hitbox.clone();
                        move |e: &MouseDownEvent, phase, window, cx| {
                            if phase.bubble() && handle_hitbox.is_hovered(window) {
                                dragged_handle.replace(Some(ix));
                                if e.click_count >= 2 {
                                    let mut borrow = flexes.lock();
                                    *borrow = vec![1.; borrow.len()];
                                    workspace.update(cx, |this, cx| this.serialize_workspace(window, cx)).log_err();

                                    window.refresh();
                                }
                                cx.stop_propagation();
                            }
                        }
                    });
                    window.on_mouse_event({
                        let workspace = self.workspace.clone();
                        let dragged_handle = Rc::clone(&layout.dragged_handle);
                        let flexes = Arc::clone(&self.flexes);
                        let child_bounds = child.bounds;
                        let axis = self.axis;
                        move |e: &MouseMoveEvent, phase, window, cx| {
                            let dragged_handle = dragged_handle.borrow();
                            if phase.bubble() && *dragged_handle == Some(ix) {
                                Self::compute_resize(
                                    &flexes,
                                    e,
                                    ix,
                                    axis,
                                    child_bounds.origin,
                                    children_size(bounds.size, axis, len),
                                    workspace.clone(),
                                    window,
                                    cx,
                                );
                            }
                        }
                    });
                }
            }

            window.on_mouse_event({
                let dragged_handle = Rc::clone(&layout.dragged_handle);
                move |_: &MouseUpEvent, phase, _window, _cx| {
                    if phase.bubble() {
                        dragged_handle.replace(None);
                    }
                }
            });
        }
    }

    impl ParentElement for PaneAxisElement {
        fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
            self.children.extend(elements);
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::Axis;
    use gpui::Bounds;
    use gpui::point;
    use gpui::px;
    use gpui::size;
    use ui::utils::CARD_GAP;

    use super::SplitDirection;
    use super::member_reaches_top;
    use super::neighbor_probe;

    #[test]
    fn neighbor_probe_lands_in_adjacent_card() {
        let bounds = Bounds::new(point(px(100.), px(100.)), size(px(200.), px(200.)));
        let center = point(px(150.), px(120.));
        let next_card = |direction: SplitDirection| match direction {
            SplitDirection::Left => Bounds::new(point(px(0.), px(100.)), size(px(100.) - CARD_GAP, px(200.))),
            SplitDirection::Right => Bounds::new(point(px(300.) + CARD_GAP, px(100.)), size(px(200.), px(200.))),
            SplitDirection::Up => Bounds::new(point(px(100.), px(0.)), size(px(200.), px(100.) - CARD_GAP)),
            SplitDirection::Down => Bounds::new(point(px(100.), px(300.) + CARD_GAP), size(px(200.), px(200.))),
        };

        for direction in [SplitDirection::Left, SplitDirection::Right, SplitDirection::Up, SplitDirection::Down] {
            let probe = neighbor_probe(bounds, center, direction);
            assert!(next_card(direction).contains(&probe), "{direction:?} probe {probe:?}");
        }
        assert_eq!(neighbor_probe(bounds, center, SplitDirection::Right).y, center.y);
        assert_eq!(neighbor_probe(bounds, center, SplitDirection::Down).x, center.x);
    }

    #[test]
    fn member_reaches_top_works() {
        assert!(member_reaches_top(Axis::Horizontal, 0));
        assert!(member_reaches_top(Axis::Horizontal, 2));
        assert!(member_reaches_top(Axis::Vertical, 0));
        assert!(!member_reaches_top(Axis::Vertical, 1));
    }
}
