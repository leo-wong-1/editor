// Cursor animation physics adapted from https://github.com/LengineerC/vscode-neovide-cursor
// Copyright (c) 2025 LengineerC, MIT License (see the repository's LICENSE).

use std::array;
use std::ops::Add;
use std::ops::Sub;
use std::time::Duration;
use std::time::Instant;

use gpui::Bounds;
use gpui::Pixels;
use gpui::Point;
use gpui::SpringConfig;
use gpui::SpringState;
use gpui::motion;
use gpui::point;
use gpui::px;
use rustc_hash::FxHashMap;

const MAX_FRAME_DURATION: Duration = Duration::from_millis(33);
const SPRING_RESET_EPSILON: f32 = 0.001;
const SPRING_ACTIVE_EPSILON: f32 = 0.01;
const CORNER_ACTIVE_DISTANCE: f32 = 0.5;
const GEOMETRY_EPSILON: f32 = 0.01;
const SHORT_MOVE_THRESHOLD: f32 = 8.0;
const LEADING_SNAP_THRESHOLD: f32 = 0.5;
const MAX_TRAIL_DISTANCE_FACTOR: f32 = 100.0;
const RANK_TRAIL_FACTORS: [f32; 4] = [1.0, 0.9, 0.5, 0.3];
// Lengths are ~95% settle times scaled from the global navigation timing, in
// the same proportions as the vscode-neovide-cursor timings (0.125s long move).
const ANIMATION_LENGTH_SECONDS: f32 = motion::NAVIGATION;
const SHORT_ANIMATION_LENGTH_SECONDS: f32 = 0.4 * ANIMATION_LENGTH_SECONDS;
const SNAP_ANIMATION_LENGTH_SECONDS: f32 = 0.16 * ANIMATION_LENGTH_SECONDS;
const ANIMATION_RESET_THRESHOLD_SECONDS: f32 = 0.6 * ANIMATION_LENGTH_SECONDS;
const TRAIL_SIZE: f32 = 1.0;
// A same-row move of at most this many em advances (one character, including
// a full-width one) snaps: typing would otherwise draw a few extra frames per key.
const SNAP_STEP_EM_ADVANCES: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LogicalCursorPosition {
    pub(crate) row: u32,
    pub(crate) column: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CursorViewport {
    content_origin: Point<Pixels>,
    text_bounds: Bounds<Pixels>,
    scroll_position: Point<f64>,
    scroll_pixel_position: Point<f64>,
    line_height: Pixels,
    em_advance: Pixels,
}

impl CursorViewport {
    pub(crate) const fn new(
        content_origin: Point<Pixels>,
        text_bounds: Bounds<Pixels>,
        scroll_position: Point<f64>,
        scroll_pixel_position: Point<f64>,
        line_height: Pixels,
        em_advance: Pixels,
    ) -> Self {
        Self { content_origin, text_bounds, scroll_position, scroll_pixel_position, line_height, em_advance }
    }

    fn is_finite(self) -> bool {
        f32::from(self.content_origin.x).is_finite()
            && f32::from(self.content_origin.y).is_finite()
            && f32::from(self.text_bounds.origin.x).is_finite()
            && f32::from(self.text_bounds.origin.y).is_finite()
            && f32::from(self.text_bounds.size.width).is_finite()
            && f32::from(self.text_bounds.size.height).is_finite()
            && self.scroll_position.x.is_finite()
            && self.scroll_position.y.is_finite()
            && self.scroll_pixel_position.x.is_finite()
            && self.scroll_pixel_position.y.is_finite()
            && f32::from(self.line_height).is_finite()
            && f32::from(self.em_advance).is_finite()
    }

    fn has_same_layout(self, other: Self) -> bool {
        self.content_origin == other.content_origin
            && self.text_bounds == other.text_bounds
            && self.line_height == other.line_height
            && self.em_advance == other.em_advance
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct AnimationPoint {
    x: f32,
    y: f32,
}

impl AnimationPoint {
    fn length(self) -> f32 {
        self.x.hypot(self.y)
    }

    fn normalized(self) -> Self {
        let length = self.length();
        if length == 0.0 || !length.is_finite() {
            return Self::default();
        }

        Self { x: self.x / length, y: self.y / length }
    }

    const fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

impl Add for AnimationPoint {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self { x: self.x + other.x, y: self.y + other.y }
    }
}

impl Sub for AnimationPoint {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self { x: self.x - other.x, y: self.y - other.y }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct CursorGeometry {
    origin: AnimationPoint,
    width: f32,
    height: f32,
}

impl CursorGeometry {
    fn from_bounds(bounds: Bounds<Pixels>) -> Self {
        Self {
            origin: AnimationPoint { x: bounds.origin.x.into(), y: bounds.origin.y.into() },
            width: bounds.size.width.into(),
            height: bounds.size.height.into(),
        }
    }

    fn center(self) -> AnimationPoint {
        AnimationPoint { x: self.origin.x + self.width / 2.0, y: self.origin.y + self.height / 2.0 }
    }

    fn is_finite(self) -> bool {
        self.origin.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width > 0.0
            && self.height > 0.0
    }

    fn has_same_size(self, other: Self) -> bool {
        nearly_equal(self.width, other.width) && nearly_equal(self.height, other.height)
    }

    fn has_same_origin(self, other: Self) -> bool {
        nearly_equal(self.origin.x, other.origin.x) && nearly_equal(self.origin.y, other.origin.y)
    }
}

/// A critically damped gpui spring holding a corner's offset from its target (rest is 0).
#[derive(Clone, Copy, Debug, Default)]
struct DampedSpringAnimation {
    state: SpringState,
}

impl DampedSpringAnimation {
    fn update(&mut self, elapsed_seconds: f32, animation_length: f32) -> bool {
        if !elapsed_seconds.is_finite()
            || elapsed_seconds < 0.0
            || !animation_length.is_finite()
            || animation_length <= elapsed_seconds
            || self.state.position.abs() < SPRING_RESET_EPSILON
        {
            self.reset();
            return false;
        }

        if elapsed_seconds == 0.0 {
            return self.state.position.abs() >= SPRING_ACTIVE_EPSILON;
        }

        self.state = SpringConfig::critically_damped(animation_length).step(self.state, 0.0, elapsed_seconds);

        if !self.state.position.is_finite()
            || !self.state.velocity.is_finite()
            || self.state.position.abs() < SPRING_RESET_EPSILON
        {
            self.reset();
            return false;
        }

        self.state.position.abs() >= SPRING_ACTIVE_EPSILON
    }

    const fn reset(&mut self) {
        self.state = SpringState { position: 0.0, velocity: 0.0 };
    }
}

#[derive(Clone, Copy, Debug)]
struct Corner {
    relative_position: AnimationPoint,
    current_position: AnimationPoint,
    target_position: AnimationPoint,
    horizontal_animation: DampedSpringAnimation,
    vertical_animation: DampedSpringAnimation,
    animation_length: f32,
}

impl Corner {
    fn new(relative_position: AnimationPoint) -> Self {
        Self {
            relative_position,
            current_position: AnimationPoint::default(),
            target_position: AnimationPoint::default(),
            horizontal_animation: DampedSpringAnimation::default(),
            vertical_animation: DampedSpringAnimation::default(),
            animation_length: 0.0,
        }
    }

    fn destination(self, geometry: CursorGeometry) -> AnimationPoint {
        let center = geometry.center();
        AnimationPoint {
            x: center.x + self.relative_position.x * geometry.width,
            y: center.y + self.relative_position.y * geometry.height,
        }
    }

    fn direction_alignment(self, geometry: CursorGeometry) -> f32 {
        let travel_direction = (self.destination(geometry) - self.current_position).normalized();
        let corner_direction = self.relative_position.normalized();
        travel_direction.x * corner_direction.x + travel_direction.y * corner_direction.y
    }

    fn snap(&mut self, geometry: CursorGeometry) {
        let destination = self.destination(geometry);
        self.current_position = destination;
        self.target_position = destination;
        self.horizontal_animation.reset();
        self.vertical_animation.reset();
    }

    fn retarget(&mut self, geometry: CursorGeometry, rank: usize) {
        let destination = self.destination(geometry);
        let horizontal_jump = (destination.x - self.target_position.x) / geometry.width.max(f32::EPSILON);
        let vertical_jump = (destination.y - self.target_position.y) / geometry.height.max(f32::EPSILON);
        let normalized_jump = AnimationPoint { x: horizontal_jump, y: vertical_jump }.normalized();
        let corner_direction = self.relative_position.normalized();
        let leading_alignment = normalized_jump.x * corner_direction.x + normalized_jump.y * corner_direction.y;
        let is_short_jump =
            horizontal_jump.abs() <= SHORT_MOVE_THRESHOLD && vertical_jump.abs() <= SPRING_RESET_EPSILON;

        let base_animation_length = if is_short_jump {
            ANIMATION_LENGTH_SECONDS.min(SHORT_ANIMATION_LENGTH_SECONDS)
        } else {
            ANIMATION_LENGTH_SECONDS
        };
        let reference_animation_length = if leading_alignment > LEADING_SNAP_THRESHOLD {
            SNAP_ANIMATION_LENGTH_SECONDS
        } else {
            base_animation_length * RANK_TRAIL_FACTORS[rank.min(3)]
        };
        self.animation_length =
            base_animation_length + (reference_animation_length - base_animation_length) * TRAIL_SIZE;

        if self.animation_length > ANIMATION_RESET_THRESHOLD_SECONDS {
            self.horizontal_animation.reset();
            self.vertical_animation.reset();
        }

        self.target_position = destination;
        self.horizontal_animation.state.position = destination.x - self.current_position.x;
        self.vertical_animation.state.position = destination.y - self.current_position.y;
    }

    fn update(&mut self, elapsed_seconds: f32, max_trail_distance: f32) -> bool {
        self.horizontal_animation.update(elapsed_seconds, self.animation_length);
        self.vertical_animation.update(elapsed_seconds, self.animation_length);
        self.horizontal_animation.state.position =
            self.horizontal_animation.state.position.clamp(-max_trail_distance, max_trail_distance);
        self.vertical_animation.state.position =
            self.vertical_animation.state.position.clamp(-max_trail_distance, max_trail_distance);
        self.current_position = AnimationPoint {
            x: self.target_position.x - self.horizontal_animation.state.position,
            y: self.target_position.y - self.vertical_animation.state.position,
        };
        self.horizontal_animation.state.position.abs() > CORNER_ACTIVE_DISTANCE
            || self.vertical_animation.state.position.abs() > CORNER_ACTIVE_DISTANCE
    }
}

#[derive(Clone)]
struct CursorMotionState {
    corners: [Corner; 4],
    target_geometry: Option<CursorGeometry>,
    last_logical_position: Option<LogicalCursorPosition>,
    last_viewport: Option<CursorViewport>,
    last_frame_at: Option<Instant>,
    active: bool,
}

#[derive(Default)]
pub(crate) struct CursorMotionStates {
    states: FxHashMap<usize, CursorMotionState>,
    newest_selection_id: Option<usize>,
    newest_state: Option<CursorMotionState>,
}

impl CursorMotionStates {
    pub(crate) fn reconcile_newest_selection(&mut self, newest_selection_id: Option<usize>) {
        // Mouse selection starts with a fresh pending id; seed it from a snapshot of the previous newest cursor
        // so click animation doesn't depend on render-time SelectionLayout equality.
        if let Some(newest_selection_id) = newest_selection_id
            && self.newest_selection_id != Some(newest_selection_id)
            && !self.states.contains_key(&newest_selection_id)
        {
            let inherited_state = self
                .newest_selection_id
                .and_then(|selection_id| self.states.get(&selection_id).cloned())
                .or_else(|| self.newest_state.clone());
            if let Some(state) = inherited_state {
                self.states.insert(newest_selection_id, state);
            }
        }

        self.newest_selection_id = newest_selection_id;
    }

    pub(crate) fn capture_newest_state(&mut self) {
        if let Some(newest_selection_id) = self.newest_selection_id
            && let Some(state) = self.states.get(&newest_selection_id)
        {
            self.newest_state = Some(state.clone());
        }
    }

    pub(crate) fn update(
        &mut self,
        selection_id: usize,
        logical_position: LogicalCursorPosition,
        target_bounds: Bounds<Pixels>,
        viewport: CursorViewport,
        now: Instant,
    ) -> Option<[Point<Pixels>; 4]> {
        self.states.entry(selection_id).or_default().update(logical_position, target_bounds, viewport, now)
    }

    pub(crate) fn remove(&mut self, selection_id: usize) {
        self.states.remove(&selection_id);
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(usize) -> bool) {
        self.states.retain(|selection_id, _| keep(*selection_id));
    }

    pub(crate) fn clear(&mut self) {
        self.states.clear();
        self.newest_selection_id = None;
        self.newest_state = None;
    }
}

impl Default for CursorMotionState {
    fn default() -> Self {
        const RELATIVE_POSITIONS: [AnimationPoint; 4] = [
            AnimationPoint { x: -0.5, y: -0.5 },
            AnimationPoint { x: 0.5, y: -0.5 },
            AnimationPoint { x: 0.5, y: 0.5 },
            AnimationPoint { x: -0.5, y: 0.5 },
        ];

        Self {
            corners: RELATIVE_POSITIONS.map(Corner::new),
            target_geometry: None,
            last_logical_position: None,
            last_viewport: None,
            last_frame_at: None,
            active: false,
        }
    }
}

impl CursorMotionState {
    fn update(
        &mut self,
        logical_position: LogicalCursorPosition,
        target_bounds: Bounds<Pixels>,
        viewport: CursorViewport,
        now: Instant,
    ) -> Option<[Point<Pixels>; 4]> {
        let target_geometry = CursorGeometry::from_bounds(target_bounds);
        if !target_geometry.is_finite() || !viewport.is_finite() {
            self.reset();
            return None;
        }

        let Some(mut previous_geometry) = self.target_geometry else {
            self.snap(logical_position, target_geometry, viewport, now);
            return None;
        };
        let Some(previous_viewport) = self.last_viewport else {
            self.snap(logical_position, target_geometry, viewport, now);
            return None;
        };

        let logical_position_changed = self.last_logical_position != Some(logical_position);
        let viewport_changed = previous_viewport != viewport;

        if viewport_changed {
            if !previous_viewport.has_same_layout(viewport) {
                self.snap(logical_position, target_geometry, viewport, now);
                return None;
            }

            self.translate(AnimationPoint {
                x: (previous_viewport.scroll_pixel_position.x - viewport.scroll_pixel_position.x) as f32,
                y: (previous_viewport.scroll_pixel_position.y - viewport.scroll_pixel_position.y) as f32,
            });
            if let Some(target_geometry) = self.target_geometry {
                previous_geometry = target_geometry;
            }
        }

        let target_origin_changed = !previous_geometry.has_same_origin(target_geometry);
        let geometry_size_changed = !previous_geometry.has_same_size(target_geometry);
        let geometry_changed = target_origin_changed || geometry_size_changed;

        if geometry_changed
            && (!logical_position_changed || is_single_character_step(previous_geometry, target_geometry, viewport))
        {
            self.snap(logical_position, target_geometry, viewport, now);
            return None;
        }

        self.last_logical_position = Some(logical_position);
        self.last_viewport = Some(viewport);
        self.target_geometry = Some(target_geometry);

        if logical_position_changed && geometry_changed {
            let elapsed = if self.active { self.elapsed_since_last_frame(now) } else { Duration::ZERO };
            self.retarget(target_geometry);
            self.advance(elapsed);
            self.last_frame_at = Some(now);
        } else if self.active {
            let elapsed = self.elapsed_since_last_frame(now);
            self.advance(elapsed);
            self.last_frame_at = Some(now);
        }

        self.active
            .then(|| self.corners.map(|corner| point(px(corner.current_position.x), px(corner.current_position.y))))
    }

    fn translate(&mut self, delta: AnimationPoint) {
        for corner in &mut self.corners {
            corner.current_position = corner.current_position + delta;
            corner.target_position = corner.target_position + delta;
        }
        if let Some(target_geometry) = &mut self.target_geometry {
            target_geometry.origin = target_geometry.origin + delta;
        }
    }

    fn reset(&mut self) {
        self.target_geometry = None;
        self.last_logical_position = None;
        self.last_viewport = None;
        self.last_frame_at = None;
        self.active = false;
        for corner in &mut self.corners {
            corner.horizontal_animation.reset();
            corner.vertical_animation.reset();
        }
    }

    fn snap(
        &mut self,
        logical_position: LogicalCursorPosition,
        geometry: CursorGeometry,
        viewport: CursorViewport,
        now: Instant,
    ) {
        for corner in &mut self.corners {
            corner.snap(geometry);
        }
        self.target_geometry = Some(geometry);
        self.last_logical_position = Some(logical_position);
        self.last_viewport = Some(viewport);
        self.last_frame_at = Some(now);
        self.active = false;
    }

    fn retarget(&mut self, geometry: CursorGeometry) {
        let mut aligned_corners: [(usize, f32); 4] =
            array::from_fn(|index| (index, self.corners[index].direction_alignment(geometry)));
        aligned_corners.sort_by(|left, right| left.1.total_cmp(&right.1));
        let mut ranks = [0; 4];
        for (rank, (index, _)) in aligned_corners.into_iter().enumerate() {
            ranks[index] = rank;
        }

        for (index, corner) in self.corners.iter_mut().enumerate() {
            corner.retarget(geometry, ranks[index]);
        }
        self.active = self.corners.iter().any(|corner| {
            corner.horizontal_animation.state.position != 0.0 || corner.vertical_animation.state.position != 0.0
        });
    }

    fn elapsed_since_last_frame(&self, now: Instant) -> Duration {
        self.last_frame_at
            .and_then(|last_frame_at| now.checked_duration_since(last_frame_at))
            .unwrap_or_default()
            .min(MAX_FRAME_DURATION)
    }

    fn advance(&mut self, elapsed: Duration) {
        let elapsed_seconds = elapsed.as_secs_f32();
        let max_trail_distance = self
            .target_geometry
            .map_or_default(|geometry| geometry.width.max(geometry.height) * MAX_TRAIL_DISTANCE_FACTOR);
        // Every corner must advance each frame, so don't short-circuit with `any`.
        let mut active = false;
        for corner in &mut self.corners {
            active |= corner.update(elapsed_seconds, max_trail_distance);
        }
        self.active = active;

        if !self.active
            && let Some(target_geometry) = self.target_geometry
        {
            for corner in &mut self.corners {
                corner.snap(target_geometry);
            }
        }
    }
}

/// Whether the cursor moved along its row by no more than one character.
fn is_single_character_step(from: CursorGeometry, to: CursorGeometry, viewport: CursorViewport) -> bool {
    nearly_equal(from.origin.y, to.origin.y)
        && (to.origin.x - from.origin.x).abs()
            <= SNAP_STEP_EM_ADVANCES * f32::from(viewport.em_advance) + GEOMETRY_EPSILON
}

fn nearly_equal(left: f32, right: f32) -> bool {
    (left - right).abs() <= GEOMETRY_EPSILON
}

// lint: expect(misplaced_item) the animation test here asserts with it too
pub(crate) fn animated_corners_overlap_target(target_bounds: Bounds<Pixels>, corners: &[Point<Pixels>; 4]) -> bool {
    let min_x = corners
        .iter()
        .map(|p| p.x)
        .min()
        .expect("the corners argument is a 4 item array, which should always have an x min");
    let max_x = corners
        .iter()
        .map(|p| p.x)
        .max()
        .expect("the corners argument is a 4 item array, which should always have an x max");
    let min_y = corners
        .iter()
        .map(|p| p.y)
        .min()
        .expect("the corners argument is a 4 item array, which should always have an y min");
    let max_y = corners
        .iter()
        .map(|p| p.y)
        .max()
        .expect("the corners argument is a 4 item array, which should always have an x max");
    let animated_bounds = Bounds::from_corners(point(min_x, min_y), point(max_x, max_y));

    animated_bounds.intersects(&target_bounds)
}

#[cfg(test)]
mod tests {
    use gpui::size;

    use super::*;

    #[test]
    fn damped_spring_decays_without_overshoot() {
        let mut spring = DampedSpringAnimation { state: SpringState { position: 100.0, velocity: 0.0 } };
        let mut previous = spring.state.position;
        let mut steps = 0;
        while spring.update(1.0 / 120.0, ANIMATION_LENGTH_SECONDS) {
            assert!(spring.state.position > 0.0 && spring.state.position < previous);
            previous = spring.state.position;
            steps += 1;
            assert!(steps < 120, "spring never settled");
        }
    }

    #[test]
    #[expect(clippy::float_cmp_const, reason = "asserts both names refer to the same constant")]
    fn long_move_is_95_percent_there_at_the_navigation_settle_time() {
        let mut spring = DampedSpringAnimation { state: SpringState { position: 100.0, velocity: 0.0 } };
        let frame = ANIMATION_LENGTH_SECONDS / 10.0;
        for _ in 0..10 {
            assert!(spring.update(frame, ANIMATION_LENGTH_SECONDS));
        }
        assert!((spring.state.position - 5.0).abs() < 0.1, "{:?}", spring.state);
        assert_eq!(ANIMATION_LENGTH_SECONDS, motion::NAVIGATION);
    }

    #[test]
    fn damped_spring_resets_on_long_frame_or_tiny_offset() {
        let mut spring = DampedSpringAnimation { state: SpringState { position: 10.0, velocity: 5.0 } };
        assert!(!spring.update(1.0, ANIMATION_LENGTH_SECONDS));
        assert_eq!(spring.state, SpringState::default());

        let mut spring = DampedSpringAnimation { state: SpringState { position: 0.0005, velocity: 0.0 } };
        assert!(!spring.update(0.01, ANIMATION_LENGTH_SECONDS));
        assert_eq!(spring.state, SpringState::default());

        let mut spring = DampedSpringAnimation { state: SpringState { position: 5.0, velocity: 0.0 } };
        assert!(spring.update(0.0, ANIMATION_LENGTH_SECONDS));
        assert_eq!(spring.state.position, 5.0);
    }

    fn viewport() -> CursorViewport {
        CursorViewport::new(
            point(px(0.), px(0.)),
            Bounds::new(point(px(0.), px(0.)), size(px(800.), px(600.))),
            Point::default(),
            Point::default(),
            px(20.),
            px(8.),
        )
    }

    fn cursor_at(x: f32, y: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(2.), px(20.)))
    }

    #[test]
    fn cursor_animates_to_new_position_and_settles() {
        let mut state = CursorMotionState::default();
        let start = Instant::now();
        let first = LogicalCursorPosition { row: 0, column: 0 };
        assert!(state.update(first, cursor_at(0., 0.), viewport(), start).is_none());

        let second = LogicalCursorPosition { row: 5, column: 20 };
        let target = cursor_at(160., 100.);
        let corners = state.update(second, target, viewport(), start).expect("move should animate");
        assert!(!animated_corners_overlap_target(target, &corners));

        let mut now = start;
        let mut frames = 0;
        while state.update(second, target, viewport(), now).is_some() {
            now += Duration::from_millis(8);
            frames += 1;
            assert!(frames < 60, "cursor animation never settled");
        }
        assert!(frames > 1);
    }

    #[test]
    fn cursor_snaps_on_a_single_character_step_along_the_row() {
        let mut state = CursorMotionState::default();
        let now = Instant::now();
        state.update(LogicalCursorPosition { row: 0, column: 0 }, cursor_at(0., 0.), viewport(), now);
        // One character, then a full-width one, forwards and back.
        for (column, x) in [(1, 8.), (3, 24.), (1, 8.), (0, 0.)] {
            let moved = state.update(LogicalCursorPosition { row: 0, column }, cursor_at(x, 0.), viewport(), now);
            assert!(moved.is_none(), "step to x={x} should snap");
        }
        // A longer move on the row, and a one-row move in the same column, still animate.
        assert!(
            state.update(LogicalCursorPosition { row: 0, column: 4 }, cursor_at(32., 0.), viewport(), now).is_some()
        );
        let mut state = CursorMotionState::default();
        state.update(LogicalCursorPosition { row: 0, column: 0 }, cursor_at(0., 0.), viewport(), now);
        assert!(
            state.update(LogicalCursorPosition { row: 1, column: 0 }, cursor_at(0., 20.), viewport(), now).is_some()
        );
    }

    #[test]
    fn cursor_snaps_when_layout_changes() {
        let mut state = CursorMotionState::default();
        let now = Instant::now();
        state.update(LogicalCursorPosition { row: 0, column: 0 }, cursor_at(0., 0.), viewport(), now);
        let mut resized = viewport();
        resized.line_height = px(24.);
        let moved = state.update(LogicalCursorPosition { row: 3, column: 3 }, cursor_at(24., 72.), resized, now);
        assert!(moved.is_none());
    }
}
