use std::time::Duration;

use crate::traits::transformable::Transformable;

/// An extension trait for adding common animations to animatable components.
pub trait CommonAnimationExt: Transformable + Sized {
    /// One full turn every `period` seconds, without re-rendering the view; all spinners share
    /// one phase.
    fn with_rotate_animation(self, period: u64) -> Self {
        self.animate_rotation(Duration::from_secs(period))
    }
}

impl<T: Transformable> CommonAnimationExt for T {}
