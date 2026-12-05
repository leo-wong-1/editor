use gpui::Pixels;

/// Child content radius: `max(0, parent_radius - parent_border - parent_padding + self_border)`.
pub(crate) fn inner_corner_radius(
    parent_radius: Pixels,
    parent_border: Pixels,
    parent_padding: Pixels,
    self_border: Pixels,
) -> Pixels {
    (parent_radius - parent_border - parent_padding + self_border).max(Pixels::ZERO)
}
