use gpui::Pixels;
use gpui::px;

use crate::DynamicSpacing;

/// Includes the gap above the window's top row (the tab bars beside the window header), which
/// moves the window.
pub const CARD_GAP: Pixels = px(CARD_GAP_PX);
const CARD_GAP_PX: f32 = 8.;

/// The tab row's height at the default UI font size (`Tab::container_height`).
const DEFAULT_TAB_ROW_PX: f32 = DynamicSpacing::Base32.base_px() + DynamicSpacing::Base04.base_px();

/// The macOS traffic lights are 14px and don't scale with the UI.
const TRAFFIC_LIGHT_SIZE_PX: f32 = 14.;

/// Pixels, not rems: the traffic lights don't scale with the UI. In from the left as the rounded
/// corner needs, centred on the top tab row below the card gap (at the default UI font size).
pub const TRAFFIC_LIGHT_POSITION: (f32, f32) =
    (16., CARD_GAP_PX + DEFAULT_TAB_ROW_PX / 2. - TRAFFIC_LIGHT_SIZE_PX / 2.);

/// With the header's 4px gap and its first button's 8px padding, the header's first text sits as
/// far right of the close button (16px) as the button is from the window edge.
const TRAFFIC_LIGHT_MARGIN_PX: f32 = 4.;

/// Only the close button is shown (`gpui_macos` hides minimize and zoom), so this is the same on
/// every macOS version.
pub const TRAFFIC_LIGHT_PADDING: f32 = TRAFFIC_LIGHT_POSITION.0 + TRAFFIC_LIGHT_SIZE_PX + TRAFFIC_LIGHT_MARGIN_PX;

#[cfg(test)]
#[expect(clippy::float_cmp_const, reason = "asserts exact layout constants")]
mod tests {
    use super::CARD_GAP_PX;
    use super::DEFAULT_TAB_ROW_PX;
    use super::TRAFFIC_LIGHT_PADDING;
    use super::TRAFFIC_LIGHT_POSITION;
    use super::TRAFFIC_LIGHT_SIZE_PX;

    #[test]
    fn traffic_lights_on_tab_row_centre_line() {
        assert_eq!(DEFAULT_TAB_ROW_PX, 36.);
        assert_eq!(TRAFFIC_LIGHT_POSITION, (16., 19.));
        assert_eq!(TRAFFIC_LIGHT_POSITION.1 + TRAFFIC_LIGHT_SIZE_PX / 2., CARD_GAP_PX + DEFAULT_TAB_ROW_PX / 2.);
    }

    #[test]
    fn traffic_light_padding_fits_close_button_only() {
        assert_eq!(TRAFFIC_LIGHT_PADDING, 34.);
    }
}
