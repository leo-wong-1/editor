use gpui::Pixels;
use gpui::Rems;
use gpui::px;
use gpui::rems;

const BASE_REM_SIZE_IN_PX: f32 = 16.0;

/// UI spacing scale. The number following "Base" is the pixel size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DynamicSpacing {
    Base00,
    Base01,
    Base02,
    Base03,
    Base04,
    Base06,
    Base08,
    Base12,
    Base16,
    Base20,
    Base24,
    Base32,
    Base40,
    Base48,
}

impl DynamicSpacing {
    pub(crate) const fn base_px(self) -> f32 {
        match self {
            DynamicSpacing::Base00 => 0.0,
            DynamicSpacing::Base01 => 1.0,
            DynamicSpacing::Base02 => 2.0,
            DynamicSpacing::Base03 => 3.0,
            DynamicSpacing::Base04 => 4.0,
            DynamicSpacing::Base06 => 6.0,
            DynamicSpacing::Base08 => 8.0,
            DynamicSpacing::Base12 => 12.0,
            DynamicSpacing::Base16 => 16.0,
            DynamicSpacing::Base20 => 20.0,
            DynamicSpacing::Base24 => 24.0,
            DynamicSpacing::Base32 => 32.0,
            DynamicSpacing::Base40 => 40.0,
            DynamicSpacing::Base48 => 48.0,
        }
    }

    /// Returns the spacing value in rems.
    pub fn rems(self) -> Rems {
        rems(self.base_px() / BASE_REM_SIZE_IN_PX)
    }

    /// Returns the spacing value in pixels.
    pub const fn px(self) -> Pixels {
        px(self.base_px())
    }
}

#[cfg(test)]
mod tests {

    use super::DynamicSpacing;
    use super::px;
    use super::rems;

    #[test]
    fn px_works() {
        assert_eq!(DynamicSpacing::Base00.px(), px(0.0));
        assert_eq!(DynamicSpacing::Base06.px(), px(6.0));
        assert_eq!(DynamicSpacing::Base48.px(), px(48.0));
    }

    #[test]
    fn base_px_matches_variant_name() {
        assert_eq!(DynamicSpacing::Base00.base_px(), 0.0);
        assert_eq!(DynamicSpacing::Base06.base_px(), 6.0);
        assert_eq!(DynamicSpacing::Base48.base_px(), 48.0);
    }

    #[test]
    fn rems_works() {
        assert_eq!(DynamicSpacing::Base16.rems(), rems(1.0));
        assert_eq!(DynamicSpacing::Base08.rems(), rems(0.5));
        assert_eq!(DynamicSpacing::Base00.rems(), rems(0.0));
    }
}
