use gpui::Styled;

use crate::ElevationIndex;

fn elevated<E: Styled>(this: E, index: ElevationIndex) -> E {
    this.bg(theme::theme().colors().elevated_surface_background)
        .rounded_lg()
        .border_1()
        .border_color(theme::theme().colors().border_variant)
        .shadow(index.shadow())
}

fn elevated_borderless<E: Styled>(this: E, index: ElevationIndex) -> E {
    this.bg(theme::theme().colors().elevated_surface_background).rounded_lg().shadow(index.shadow())
}

/// Extends [`gpui::Styled`] with ed-specific styling methods.
pub trait StyledExt: Styled + Sized {
    /// Sets `flex()`, `flex_row()`, `items_center()`.
    fn h_flex(self) -> Self {
        self.flex().flex_row().items_center()
    }

    /// Sets `flex()`, `flex_col()`.
    fn v_flex(self) -> Self {
        self.flex().flex_col()
    }

    /// Above editors and panels but below popovers, context menus and modals: notifications,
    /// palettes, floating windows and panels.
    fn elevation_2(self) -> Self {
        elevated(self, ElevationIndex::ElevatedSurface)
    }

    /// Borderless [`elevation_2`](Self::elevation_2).
    fn elevation_2_borderless(self) -> Self {
        elevated_borderless(self, ElevationIndex::ElevatedSurface)
    }

    /// Above everything, over the wash layer. Interaction outside must dismiss the modal (or prompt,
    /// then dismiss); otherwise use [`elevation_2`](Self::elevation_2).
    fn elevation_3(self) -> Self {
        elevated(self, ElevationIndex::ModalSurface)
    }
}

impl<E: Styled> StyledExt for E {}
