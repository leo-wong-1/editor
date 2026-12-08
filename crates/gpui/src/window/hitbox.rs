use std::fmt::Debug;
use std::hash::Hash;
use std::ops::Deref;

use smallvec::SmallVec;

use super::ContentMask;
use super::Window;
use crate::Bounds;
use crate::CursorStyle;
use crate::Pixels;

#[derive(Clone)]
pub(crate) struct CursorStyleRequest {
    pub(crate) hitbox_id: Option<HitboxId>,
    pub(crate) style: CursorStyle,
}

#[derive(Default, Eq, PartialEq)]
pub(crate) struct HitTest {
    pub(crate) ids: SmallVec<[HitboxId; 8]>,
    pub(crate) hover_hitbox_count: usize,
}

/// A type of window control area that corresponds to the platform window.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WindowControlArea {
    /// An area that allows dragging of the platform window.
    Drag,
    /// An area that allows closing of the platform window.
    Close,
    /// An area that allows maximizing of the platform window.
    Max,
    /// An area that allows minimizing of the platform window.
    Min,
}

/// An identifier for a [Hitbox] which also includes [HitboxBehavior].
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct HitboxId(pub(super) u64);

impl HitboxId {
    /// `false` during keyboard input modality, so keyboard navigation suppresses hover highlights.
    /// Use this for mouse handling and hover styles; scroll uses [`Self::should_handle_scroll`].
    pub fn is_hovered(self, window: &Window) -> bool {
        if window.last_input_was_keyboard() {
            return false;
        }
        self.hit_test(window)
    }

    pub(crate) fn is_hovered_ignoring_last_input(self, window: &Window) -> bool {
        self.hit_test(window)
    }

    fn hit_test(self, window: &Window) -> bool {
        let hit_test = &window.mouse_hit_test;
        for id in hit_test.ids.iter().take(hit_test.hover_hitbox_count) {
            if self == *id {
                return true;
            }
        }
        false
    }

    /// For `ScrollWheelEvent` only; otherwise use `is_hovered` (see [`Hitbox::is_hovered`]).
    pub(crate) fn should_handle_scroll(self, window: &Window) -> bool {
        window.mouse_hit_test.ids.contains(&self)
    }

    pub(super) const fn next(self) -> HitboxId {
        HitboxId(self.0.wrapping_add(1))
    }
}

/// A rectangular region that potentially blocks hitboxes inserted prior.
/// See [Window::insert_hitbox] for more details.
#[derive(Clone, Debug)]
pub struct Hitbox {
    /// A unique identifier for the hitbox.
    pub id: HitboxId,
    /// The bounds of the hitbox.
    pub bounds: Bounds<Pixels>,
    /// The content mask when the hitbox was inserted.
    pub(crate) content_mask: ContentMask<Pixels>,
    /// Flags that specify hitbox behavior.
    pub(crate) behavior: HitboxBehavior,
}

impl Deref for Hitbox {
    type Target = Bounds<Pixels>;

    fn deref(&self) -> &Self::Target {
        &self.bounds
    }
}

impl Hitbox {
    /// `false` behind a `BlockMouse`/`BlockMouseExceptScroll` hitbox or in keyboard modality. Scroll
    /// uses `should_handle_scroll`, so overlays can block interaction while still letting outer containers scroll.
    pub fn is_hovered(&self, window: &Window) -> bool {
        self.id.is_hovered(window)
    }

    /// For `ScrollWheelEvent` only; `false` behind a `BlockMouse` hitbox (see [`Hitbox::is_hovered`]).
    pub fn should_handle_scroll(&self, window: &Window) -> bool {
        self.id.should_handle_scroll(window)
    }
}

/// How the hitbox affects mouse behavior.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum HitboxBehavior {
    /// Normal hitbox mouse behavior, doesn't affect mouse handling for other hitboxes.
    #[default]
    Normal,

    /// Hitboxes behind are neither hovered nor scrollable. This also drives hover styles and tooltips,
    /// so clicks never reach elements that aren't considered hovered.
    BlockMouse,

    /// Hitboxes behind are not hovered but still handle scroll; to block scroll too, add a
    /// `ScrollWheelEvent` handler that calls `cx.stop_propagation()`.
    BlockMouseExceptScroll,
}
