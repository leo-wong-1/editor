use std::f32::consts::TAU;
use std::time::Duration;

use gpui_shared_string::SharedString;
use gpui_util::ResultExt as _;

use crate::App;
use crate::Bounds;
use crate::Element;
use crate::GlobalElementId;
use crate::Hitbox;
use crate::InteractiveElement;
use crate::Interactivity;
use crate::IntoElement;
use crate::LayoutId;
use crate::Pixels;
use crate::Point;
use crate::Radians;
use crate::Size;
use crate::SpriteAnimation;
use crate::StyleRefinement;
use crate::Styled;
use crate::TransformationMatrix;
use crate::Window;
use crate::point;
use crate::px;
use crate::radians;
use crate::size;

/// An SVG element.
pub struct Svg {
    interactivity: Interactivity,
    transformation: Option<Transformation>,
    rotation_period: Option<Duration>,
    /// The SVG compiled into the binary, and the path that names it in the sprite cache.
    embedded: Option<(&'static str, &'static [u8])>,
}

/// Create a new SVG element.
pub fn svg() -> Svg {
    Svg { interactivity: Interactivity::default(), transformation: None, rotation_period: None, embedded: None }
}

impl Svg {
    /// Render an SVG compiled into the binary; `path` names it in the sprite cache.
    pub const fn embedded(mut self, path: &'static str, data: &'static [u8]) -> Self {
        self.embedded = Some((path, data));
        self
    }

    /// Transform the SVG element with the given transformation.
    /// Note that this won't effect the hitbox or layout of the element, only the rendering.
    pub const fn with_transformation(mut self, transformation: Transformation) -> Self {
        self.transformation = Some(transformation);
        self
    }

    /// Rotate the SVG clockwise continuously, one full turn per `period`, starting from
    /// [`Self::with_transformation`] and phase-locked to the app's shared animation clock.
    ///
    /// The SVG is painted once; the window turns it in the scene it already has and
    /// presents that again, so no view re-renders to advance it.
    pub const fn with_rotation_period(mut self, period: Duration) -> Self {
        self.rotation_period = Some(period);
        self
    }
}

impl Element for Svg {
    type RequestLayoutState = ();
    type PrepaintState = Option<Hitbox>;

    fn id(&self) -> Option<crate::ElementId> {
        self.interactivity.element_id.clone()
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let layout_id = self
            .interactivity
            .request_layout(global_id, window, cx, |style, window, cx| window.request_layout(style, None, cx));
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Hitbox> {
        self.interactivity.prepaint(global_id, bounds, bounds.size, window, cx, |_, _, hitbox, _, _| hitbox)
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Option<Hitbox>,
        window: &mut Window,
        cx: &mut App,
    ) where
        Self: Sized,
    {
        self.interactivity.paint(global_id, bounds, hitbox.as_ref(), window, cx, |style, window, cx| {
            let (Some((path, bytes)), Some(color)) = (self.embedded, style.text.color) else {
                return;
            };
            let center = bounds.center();
            let scale_factor = window.scale_factor();
            let base = self.transformation.unwrap_or_default();
            let transformation = base.into_matrix(center, scale_factor);
            let animation = self
                .rotation_period
                .filter(|period| !period.is_zero())
                .map(|period| SpriteAnimation::new(base, period, center, scale_factor));

            window
                .paint_svg_sprite(bounds, SharedString::new_static(path), bytes, transformation, animation, color, cx)
                .log_err();
        });
    }
}

impl IntoElement for Svg {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Styled for Svg {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.interactivity.base_style
    }
}

impl InteractiveElement for Svg {
    fn interactivity(&mut self) -> &mut Interactivity {
        &mut self.interactivity
    }
}

/// A transformation to apply to an SVG element.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transformation {
    scale: Size<f32>,
    translate: Point<Pixels>,
    rotate: Radians,
}

impl Default for Transformation {
    fn default() -> Self {
        Self { scale: size(1.0, 1.0), translate: point(px(0.0), px(0.0)), rotate: radians(0.0) }
    }
}

impl Transformation {
    /// This transformation turned clockwise by as much of a full turn as `elapsed` is into `period`.
    pub(crate) fn turned(self, period: Duration, elapsed: Duration) -> Self {
        // Reduce modulo the period before f32 conversion, which loses sub-second precision at scale.
        let turn =
            Duration::from_nanos((elapsed.as_nanos() % period.as_nanos()) as u64).as_secs_f32() / period.as_secs_f32();
        Self { rotate: radians(self.rotate.0 + TAU * turn), ..self }
    }

    pub(crate) fn into_matrix(self, center: Point<Pixels>, scale_factor: f32) -> TransformationMatrix {
        //Note: if you read this as a sequence of matrix multiplications, start from the bottom
        TransformationMatrix::unit()
            .translate(center.scale(scale_factor) + self.translate.scale(scale_factor))
            .rotate(self.rotate)
            .scale(self.scale)
            .translate(center.scale(-scale_factor))
    }
}
