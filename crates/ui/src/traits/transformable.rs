use std::time::Duration;

/// A trait for components that can be transformed.
pub trait Transformable {
    /// Rotates the element continuously, one full turn per `period`
    /// (see [`gpui::Svg::with_rotation_period`]).
    fn animate_rotation(self, period: Duration) -> Self;
}
