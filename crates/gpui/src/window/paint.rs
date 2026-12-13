use std::borrow::Cow;
use std::ops::Range;

use exception::Exception;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use super::ContentMask;
use super::Window;
use crate::App;
use crate::AtlasTile;
use crate::Background;
use crate::BorderStyle;
use crate::Bounds;
use crate::BoxShadow;
use crate::Corners;
use crate::DevicePixels;
use crate::Edges;
use crate::FontId;
use crate::GlyphId;
use crate::Hsla;
use crate::IsZero as _;
use crate::MonochromeSprite;
use crate::Path;
use crate::Pixels;
use crate::Point;
use crate::PolychromeSprite;
use crate::Quad;
use crate::RenderGlyphParams;
use crate::RenderImage;
use crate::RenderImageParams;
use crate::RenderSvgParams;
use crate::SMOOTH_SVG_SCALE_FACTOR;
use crate::SUBPIXEL_VARIANTS_X;
use crate::SUBPIXEL_VARIANTS_Y;
use crate::ScaledPixels;
use crate::Shadow;
use crate::SharedString;
use crate::Size;
use crate::SpriteAnimation;
use crate::StrikethroughStyle;
use crate::TransformationMatrix;
// lint: expect(module_cycle)
use crate::UiText;
use crate::Underline;
use crate::UnderlineStyle;
use crate::point;
use crate::px;
use crate::scene::SceneRecording;
use crate::size;
use crate::transparent_black;
use crate::util::ceil_to_device_pixel;
use crate::util::round_half_toward_zero;
use crate::util::round_stroke_to_device_pixel;
use crate::util::round_to_device_pixel;

const MAX_GLYPH_CACHE_ENTRIES: usize = 1 << 14;

/// A window's painted glyphs, so a repeated glyph skips the text system and atlas locks.
/// Entries stay valid because the atlas never removes a glyph tile.
#[derive(Default)]
pub(super) struct GlyphCache {
    entries: FxHashMap<RenderGlyphParams, (Bounds<DevicePixels>, Option<AtlasTile>)>,
}

impl GlyphCache {
    fn get_or_insert_with(
        &mut self,
        params: RenderGlyphParams,
        resolve: impl FnOnce(&RenderGlyphParams) -> Result<(Bounds<DevicePixels>, Option<AtlasTile>), Exception>,
    ) -> Result<(Bounds<DevicePixels>, Option<AtlasTile>), Exception> {
        if let Some(entry) = self.entries.get(&params) {
            return Ok(*entry);
        }
        let entry = resolve(&params)?;
        if self.entries.len() >= MAX_GLYPH_CACHE_ENTRIES {
            self.entries.clear();
        }
        self.entries.insert(params, entry);
        Ok(entry)
    }
}

/// How far from whole device pixels a replay offset may be.
const DEVICE_PIXEL_TOLERANCE: f32 = 0.01;

/// The primitives and text a stretch of painting added, kept so later frames can add them again
/// elsewhere ([`Window::replay_paint`]) instead of painting.
pub struct PaintRecording {
    scene: SceneRecording,
    // lint: expect(module_cycle)
    ui_texts: Vec<UiText>,
    content_mask: ContentMask<Pixels>,
    opacity: f32,
    scale_factor: f32,
    /// Whether every primitive that a move along x could show is in the
    /// recording and moves with its bounds, and the same for y.
    movable_x: bool,
    movable_y: bool,
}

impl PaintRecording {
    /// The whole device pixels to move the recording by to replay it at
    /// `offset`, if a replay there gives what painting there would.
    fn replay_offset(
        &self,
        content_mask: ContentMask<Pixels>,
        opacity: f32,
        scale_factor: f32,
        offset: Point<Pixels>,
    ) -> Option<Point<ScaledPixels>> {
        let device_offset = offset.scale(scale_factor);
        let snapped_offset = device_offset.map(|c| ScaledPixels(c.0.round()));
        let replays = self.content_mask == content_mask
            && self.opacity == opacity
            && self.scale_factor == scale_factor
            && (self.movable_x || offset.x.is_zero())
            && (self.movable_y || offset.y.is_zero())
            && (device_offset.x.0 - snapped_offset.x.0).abs() <= DEVICE_PIXEL_TOLERANCE
            && (device_offset.y.0 - snapped_offset.y.0).abs() <= DEVICE_PIXEL_TOLERANCE;
        replays.then_some(snapped_offset)
    }
}

impl Window {
    /// `paint` must add nothing but primitives and text: no hitboxes, listeners or input handlers.
    /// `None` when what it painted can't be replayed (an animated sprite).
    pub fn record_paint(&mut self, paint: impl FnOnce(&mut Self)) -> Option<PaintRecording> {
        let scene_start = self.next_frame.scene.len();
        // lint: expect(module_cycle)
        let ui_texts_start = self.ui_text_count();
        let pinned = self.next_frame.scene.pinned();
        paint(self);
        let scene = self.next_frame.scene.record(scene_start)?;
        let pinned_after = self.next_frame.scene.pinned();
        Some(PaintRecording {
            movable_x: scene.moves_with_bounds && pinned.x == pinned_after.x,
            movable_y: scene.moves_with_bounds && pinned.y == pinned_after.y,
            scene,
            // lint: expect(module_cycle)
            ui_texts: self.ui_texts_since(ui_texts_start),
            content_mask: self.content_mask(),
            opacity: self.element_opacity(),
            scale_factor: self.scale_factor(),
        })
    }

    /// Returns false, adding nothing, when that would differ from repainting: content mask, opacity or
    /// scale changed, or `offset` isn't whole device pixels or moves along an axis with clipped/transformed primitives.
    pub fn replay_paint(&mut self, recording: &PaintRecording, offset: Point<Pixels>) -> bool {
        let Some(device_offset) =
            recording.replay_offset(self.content_mask(), self.element_opacity(), self.scale_factor(), offset)
        else {
            return false;
        };
        self.next_frame.scene.replay_moved(&recording.scene, device_offset);
        // lint: expect(module_cycle)
        self.replay_ui_texts(&recording.ui_texts, offset, &recording.content_mask.bounds);
        true
    }

    /// Notes that a painter left out a primitive clipped away by the content
    /// mask, so a recording of its painting can't be moved.
    pub(crate) fn skip_clipped_primitive(&mut self, bounds: &Bounds<Pixels>) {
        let mask = self.content_mask().bounds;
        self.next_frame.scene.skip_clipped(bounds, &mask);
    }

    /// Rounds a logical value to the nearest device pixel.
    #[inline]
    pub fn pixel_snap(&self, value: Pixels) -> Pixels {
        px(round_to_device_pixel(value.0, self.scale_factor()) / self.scale_factor())
    }

    /// f64 variant of [`Self::pixel_snap`].
    #[inline]
    pub fn pixel_snap_f64(&self, value: f64) -> f64 {
        let scale_factor = f64::from(self.scale_factor());
        round_half_toward_zero_f64(value * scale_factor) / scale_factor
    }

    /// Snaps a bounds' origin and size to the nearest device pixel.
    #[inline]
    pub fn pixel_snap_bounds(&self, bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        bounds.map(|c| self.pixel_snap(c))
    }

    /// Snaps a point's coordinates to the nearest device pixel.
    #[inline]
    pub(crate) fn pixel_snap_point(&self, position: Point<Pixels>) -> Point<Pixels> {
        position.map(|c| self.pixel_snap(c))
    }

    /// Returns the snapped device-space bounds used to paint an underline.
    pub fn underline_bounds(
        &self,
        origin: Point<Pixels>,
        width: Pixels,
        style: &UnderlineStyle,
    ) -> Bounds<ScaledPixels> {
        let scale_factor = self.scale_factor();
        let thickness = self.snap_stroke(style.thickness);
        let height = if style.wavy { ScaledPixels(thickness.0 * 3.) } else { thickness };
        Bounds {
            origin: origin.map(|c| ScaledPixels(round_to_device_pixel(c.0, scale_factor))),
            size: size(self.snap_stroke(width), height),
        }
    }

    /// Paints an underline excluding absolute device-space horizontal spans.
    pub fn paint_underline_with_exclusions(
        &mut self,
        origin: Point<Pixels>,
        width: Pixels,
        style: &UnderlineStyle,
        exclusions: &[Range<ScaledPixels>],
    ) {
        let underline = self.underline(origin, width, style);
        if exclusions.is_empty() {
            self.next_frame.scene.insert_primitive(underline);
            return;
        }

        let bounds = underline.bounds.intersect(&underline.content_mask.bounds);
        if bounds.is_empty() {
            return;
        }

        let mut exclusions = exclusions
            .iter()
            .filter_map(|span| {
                let start = span.start.max(bounds.left());
                let end = span.end.min(bounds.right());
                (start < end).then_some(start..end)
            })
            .collect::<SmallVec<[_; 4]>>();
        if exclusions.is_empty() {
            self.next_frame.scene.insert_primitive(underline);
            return;
        }
        exclusions.sort_unstable_by_key(|span| span.start);

        let mut paint_span = |start, end| {
            self.next_frame.scene.insert_primitive(Underline {
                content_mask: ContentMask {
                    bounds: Bounds::from_corners(point(start, bounds.top()), point(end, bounds.bottom())),
                },
                ..underline
            });
        };
        let mut start = bounds.left();
        for exclusion in exclusions {
            if start < exclusion.start {
                paint_span(start, exclusion.start);
            }
            start = start.max(exclusion.end);
        }
        if start < bounds.right() {
            paint_span(start, bounds.right());
        }
    }

    fn underline(&self, origin: Point<Pixels>, width: Pixels, style: &UnderlineStyle) -> Underline {
        Underline {
            order: 0,
            pad: 0,
            bounds: self.underline_bounds(origin, width, style),
            content_mask: self.snapped_content_mask(),
            color: style.color.unwrap_or_default().opacity(self.element_opacity()),
            thickness: self.snap_stroke(style.thickness),
            wavy: style.wavy.into(),
        }
    }

    #[inline]
    fn snap_bounds(&self, bounds: Bounds<Pixels>) -> Bounds<ScaledPixels> {
        let scale_factor = self.scale_factor();
        let left = round_to_device_pixel(bounds.left().0, scale_factor);
        let top = round_to_device_pixel(bounds.top().0, scale_factor);
        let right = round_to_device_pixel(bounds.right().0, scale_factor).max(left);
        let bottom = round_to_device_pixel(bounds.bottom().0, scale_factor).max(top);
        Bounds::from_corners(
            point(ScaledPixels(left), ScaledPixels(top)),
            point(ScaledPixels(right), ScaledPixels(bottom)),
        )
    }

    /// Rounds half-to-zero but clamps any non-zero input up to 1 dp so thin strokes do not disappear.
    #[inline]
    fn snap_stroke(&self, value: Pixels) -> ScaledPixels {
        ScaledPixels(round_stroke_to_device_pixel(value.0, self.scale_factor()))
    }

    #[inline]
    fn snap_border_widths(&self, edges: Edges<Pixels>) -> Edges<ScaledPixels> {
        edges.map(|e| self.snap_stroke(*e))
    }

    /// Floors the near edge and ceils the far edge, producing a strict superset of the raw region.
    #[inline]
    fn cover_bounds(&self, bounds: Bounds<Pixels>) -> Bounds<ScaledPixels> {
        cover_bounds(bounds, self.scale_factor())
    }

    #[inline]
    fn snapped_content_mask(&self) -> ContentMask<ScaledPixels> {
        ContentMask { bounds: self.cover_bounds(self.content_mask().bounds) }
    }

    /// A layer is a batch of non-overlapping geometry with the same draw order.
    pub fn paint_layer<R>(&mut self, bounds: Bounds<Pixels>, f: impl FnOnce(&mut Self) -> R) -> R {
        let content_mask = self.content_mask();
        let clipped_bounds = bounds.intersect(&content_mask.bounds);
        self.next_frame.scene.cut_layer(&bounds, &content_mask.bounds);
        if !clipped_bounds.is_empty() {
            self.next_frame.scene.push_layer(self.cover_bounds(clipped_bounds));
        }

        let result = f(self);

        if !clipped_bounds.is_empty() {
            self.next_frame.scene.pop_layer();
        }

        result
    }

    /// Inset shadows are skipped; paint those with [`Self::paint_inset_shadows`] after the background.
    pub fn paint_drop_shadows(&mut self, bounds: Bounds<Pixels>, corner_radii: Corners<Pixels>, shadows: &[BoxShadow]) {
        let scale_factor = self.scale_factor();
        let content_mask = self.snapped_content_mask();
        let opacity = self.element_opacity();
        let element_bounds = self.cover_bounds(bounds);
        let element_corner_radii = corner_radii.scale(scale_factor);
        for shadow in shadows {
            if shadow.inset {
                continue;
            }
            let shadow_bounds = (bounds + shadow.offset).dilate(shadow.spread_radius);
            self.next_frame.scene.insert_primitive(Shadow {
                order: 0,
                blur_radius: shadow.blur_radius.scale(scale_factor),
                bounds: self.cover_bounds(shadow_bounds),
                content_mask,
                corner_radii: corner_radii.scale(scale_factor),
                color: shadow.color.opacity(opacity),
                element_bounds,
                element_corner_radii,
                inset: 0,
                pad: 0,
            });
        }
    }

    /// Call after the element's background so the shadow layers on top of the fill; drop shadows
    /// are skipped (see [`Self::paint_drop_shadows`]).
    pub(crate) fn paint_inset_shadows(
        &mut self,
        bounds: Bounds<Pixels>,
        corner_radii: Corners<Pixels>,
        shadows: &[BoxShadow],
    ) {
        let scale_factor = self.scale_factor();
        let content_mask = self.snapped_content_mask();
        let opacity = self.element_opacity();
        let element_bounds = self.cover_bounds(bounds);
        let element_corner_radii = corner_radii.scale(scale_factor);
        for shadow in shadows {
            if !shadow.inset {
                continue;
            }
            let hole = (bounds + shadow.offset).dilate(-shadow.spread_radius);
            // Clamp at zero so a large spread can't produce negative radii, which would
            // break the SDF in the shader.
            let zero = Pixels::ZERO;
            let hole_corner_radii = Corners {
                top_left: (corner_radii.top_left - shadow.spread_radius).max(zero),
                top_right: (corner_radii.top_right - shadow.spread_radius).max(zero),
                bottom_right: (corner_radii.bottom_right - shadow.spread_radius).max(zero),
                bottom_left: (corner_radii.bottom_left - shadow.spread_radius).max(zero),
            };
            self.next_frame.scene.insert_primitive(Shadow {
                order: 0,
                blur_radius: shadow.blur_radius.scale(scale_factor),
                bounds: self.cover_bounds(hole),
                content_mask,
                corner_radii: hole_corner_radii.scale(scale_factor),
                color: shadow.color.opacity(opacity),
                element_bounds,
                element_corner_radii,
                inset: 1,
                pad: 0,
            });
        }
    }

    fn largest_border_interior(quad: &Quad) -> Bounds<ScaledPixels> {
        let radii = &quad.corner_radii;
        let widths = &quad.border_widths;
        let edge_radii = Edges {
            top: radii.top_left.max(radii.top_right),
            right: radii.top_right.max(radii.bottom_right),
            bottom: radii.bottom_left.max(radii.bottom_right),
            left: radii.top_left.max(radii.bottom_left),
        };

        let antialias_inset = point(ScaledPixels(1.0), ScaledPixels(1.0));
        let inset_bounds = |top_left_inset, bottom_right_inset| {
            Bounds::from_corners(
                quad.bounds.origin + top_left_inset + antialias_inset,
                quad.bounds.bottom_right() - bottom_right_inset - antialias_inset,
            )
        };

        // Rounded corners need only be excluded on one axis. Either candidate
        // is empty of border pixels, so use the larger interior.
        let horizontal_band = inset_bounds(
            point(widths.left, widths.top.max(edge_radii.top)),
            point(widths.right, widths.bottom.max(edge_radii.bottom)),
        );
        let vertical_band = inset_bounds(
            point(widths.left.max(edge_radii.left), widths.top),
            point(widths.right.max(edge_radii.right), widths.bottom),
        );

        let area = |bounds: &Bounds<ScaledPixels>| bounds.size.width.0.max(0.) * bounds.size.height.0.max(0.);
        if area(&horizontal_band) >= area(&vertical_band) { horizontal_band } else { vertical_band }
    }

    /// `quad.corner_radii` may exceed the bounds, which renders badly with dashed borders; use
    /// `Corners::clamp_radii_for_quad_size` to fit them. Radii that fit the bounds also fit the painted quad.
    pub fn paint_quad(&mut self, quad: PaintQuad) {
        let opacity = self.element_opacity();
        let snapped_bounds = self.snap_bounds(quad.bounds);
        let corner_radii =
            snap_corner_radii(quad.corner_radii, quad.bounds.size, snapped_bounds.size, self.scale_factor());
        let snapped_border_widths = self.snap_border_widths(quad.border_widths);
        let quad = Quad {
            order: 0,
            bounds: snapped_bounds,
            content_mask: self.snapped_content_mask(),
            background: quad.background.opacity(opacity),
            border_color: quad.border_color.opacity(opacity),
            corner_radii,
            border_widths: snapped_border_widths,
            border_style: quad.border_style,
        };

        if !quad.background.is_transparent() {
            self.next_frame.scene.insert_primitive(quad);
            return;
        }

        // Splitting a border-only quad around its empty interior avoids shading
        // every transparent pixel inside large outlines.
        let outer_bounds = quad.bounds;
        let inner_bounds = Self::largest_border_interior(&quad);

        if inner_bounds.is_empty() {
            self.next_frame.scene.insert_primitive(quad);
            return;
        }

        let strips = [
            // Top
            Bounds::from_corners(outer_bounds.origin, point(outer_bounds.right(), inner_bounds.top())),
            // Bottom
            Bounds::from_corners(point(outer_bounds.left(), inner_bounds.bottom()), outer_bounds.bottom_right()),
            // Left
            Bounds::from_corners(point(outer_bounds.left(), inner_bounds.top()), inner_bounds.bottom_left()),
            // Right
            Bounds::from_corners(inner_bounds.top_right(), point(outer_bounds.right(), inner_bounds.bottom())),
        ];

        for strip in strips {
            let content_mask_bounds = quad.content_mask.bounds.intersect(&strip);
            if !content_mask_bounds.is_empty() {
                self.next_frame
                    .scene
                    .insert_primitive(Quad { content_mask: ContentMask { bounds: content_mask_bounds }, ..quad });
            }
        }
    }

    pub fn paint_path(&mut self, mut path: Path<Pixels>, color: impl Into<Background>) {
        let scale_factor = self.scale_factor();
        let content_mask = self.content_mask();
        let opacity = self.element_opacity();
        path.content_mask = content_mask;
        let color: Background = color.into();
        path.color = color.opacity(opacity);
        self.next_frame.scene.insert_primitive(path.scale(scale_factor));
    }

    pub fn paint_underline(&mut self, origin: Point<Pixels>, width: Pixels, style: &UnderlineStyle) {
        let underline = self.underline(origin, width, style);
        self.next_frame.scene.insert_primitive(underline);
    }

    pub(crate) fn paint_strikethrough(&mut self, origin: Point<Pixels>, width: Pixels, style: &StrikethroughStyle) {
        let scale_factor = self.scale_factor();
        let height = style.thickness;
        let bounds = Bounds {
            origin: origin.map(|c| ScaledPixels(round_to_device_pixel(c.0, scale_factor))),
            size: size(self.snap_stroke(width), self.snap_stroke(height)),
        };
        let opacity = self.element_opacity();

        self.next_frame.scene.insert_primitive(Underline {
            order: 0,
            pad: 0,
            bounds,
            content_mask: self.snapped_content_mask(),
            thickness: self.snap_stroke(style.thickness),
            color: style.color.unwrap_or_default().opacity(opacity),
            wavy: false.into(),
        });
    }

    /// The glyph's raster bounds and atlas tile, rasterizing it on first use. No tile means nothing to draw.
    fn glyph_sprite(
        &mut self,
        params: RenderGlyphParams,
    ) -> Result<(Bounds<DevicePixels>, Option<AtlasTile>), Exception> {
        let text_system = &self.text_system;
        let sprite_atlas = &self.sprite_atlas;
        self.glyph_cache.get_or_insert_with(params, |params| {
            let raster_bounds = text_system.raster_bounds(params)?;
            if raster_bounds.is_zero() {
                return Ok((raster_bounds, None));
            }
            let tile = sprite_atlas.get_or_insert_with(params.clone().into(), &mut || {
                let (size, bytes) = text_system.rasterize_glyph(params)?;
                Ok(Some((size, Cow::Owned(bytes))))
            })?;
            Ok((raster_bounds, tile))
        })
    }

    /// The origin's y is the glyph baseline. Prefer [`ShapedLine::paint`](crate::ShapedLine::paint);
    /// this is only for a single already-shaped glyph.
    pub(crate) fn paint_glyph(
        &mut self,
        origin: Point<Pixels>,
        font_id: FontId,
        glyph_id: GlyphId,
        font_size: Pixels,
        color: Hsla,
    ) -> Result<(), Exception> {
        let element_opacity = self.element_opacity();
        let scale_factor = self.scale_factor();
        let glyph_origin = origin.scale(scale_factor);

        let quantized_origin = Point::new(
            round_half_toward_zero(glyph_origin.x.0 * SUBPIXEL_VARIANTS_X as f32) / SUBPIXEL_VARIANTS_X as f32,
            round_half_toward_zero(glyph_origin.y.0 * SUBPIXEL_VARIANTS_Y as f32) / SUBPIXEL_VARIANTS_Y as f32,
        );
        let subpixel_variant = Point::new(
            (quantized_origin.x.fract() * SUBPIXEL_VARIANTS_X as f32) as u8,
            (quantized_origin.y.fract() * SUBPIXEL_VARIANTS_Y as f32) as u8,
        );
        let integer_origin = quantized_origin.map(|c| ScaledPixels(c.trunc()));
        let dilation = self.text_system().glyph_dilation_for_color(color);
        let params = RenderGlyphParams {
            font_id,
            glyph_id,
            font_size,
            subpixel_variant,
            scale_factor,
            is_emoji: false,
            dilation,
        };

        let (raster_bounds, tile) = self.glyph_sprite(params)?;
        if let Some(tile) = tile {
            let bounds = Bounds {
                origin: integer_origin + raster_bounds.origin.map(Into::into),
                size: tile.bounds.size.map(Into::into),
            };
            let content_mask = self.snapped_content_mask();

            self.next_frame.scene.insert_primitive(MonochromeSprite {
                order: 0,
                animation: 0,
                bounds,
                content_mask,
                color: color.opacity(element_opacity),
                tile,
                transformation: TransformationMatrix::unit(),
            });
        }
        Ok(())
    }

    /// The origin's y is the glyph baseline. Prefer [`ShapedLine::paint`](crate::ShapedLine::paint);
    /// this is only for a single already-shaped emoji.
    pub(crate) fn paint_emoji(
        &mut self,
        origin: Point<Pixels>,
        font_id: FontId,
        glyph_id: GlyphId,
        font_size: Pixels,
    ) -> Result<(), Exception> {
        let scale_factor = self.scale_factor();
        let glyph_origin = origin.scale(scale_factor);
        let integer_origin = glyph_origin.map(|c| ScaledPixels(round_half_toward_zero(c.0)));
        let params = RenderGlyphParams {
            font_id,
            glyph_id,
            font_size,
            subpixel_variant: Point::default(),
            scale_factor,
            is_emoji: true,
            dilation: 0,
        };

        let (raster_bounds, tile) = self.glyph_sprite(params)?;
        if let Some(tile) = tile {
            let bounds = Bounds {
                origin: integer_origin + raster_bounds.origin.map(Into::into),
                size: tile.bounds.size.map(Into::into),
            };
            let content_mask = self.snapped_content_mask();
            let opacity = self.element_opacity();

            self.next_frame.scene.insert_primitive(PolychromeSprite {
                order: 0,
                pad: 0,
                grayscale: false.into(),
                bounds,
                corner_radii: Corners::default(),
                content_mask,
                tile,
                opacity,
            });
        }
        Ok(())
    }

    /// Like [`Self::paint_svg`], with an `animation` the window applies before every
    /// present, so the view isn't re-rendered to advance it.
    pub(crate) fn paint_svg_sprite(
        &mut self,
        bounds: Bounds<Pixels>,
        path: SharedString,
        data: &[u8],
        transformation: TransformationMatrix,
        animation: Option<SpriteAnimation>,
        color: Hsla,
        cx: &App,
    ) -> Result<(), Exception> {
        let element_opacity = self.element_opacity();
        let bounds = self.snap_bounds(bounds);

        let params = RenderSvgParams {
            path,
            size: bounds.size.map(|pixels| DevicePixels::from((pixels.0 * SMOOTH_SVG_SCALE_FACTOR).ceil() as i32)),
        };

        let Some(tile) = self.sprite_atlas.get_or_insert_with(params.clone().into(), &mut || {
            let (size, bytes) = cx.svg_renderer.render_alpha_mask(&params, data)?;
            Ok(Some((size, Cow::Owned(bytes))))
        })?
        else {
            return Ok(());
        };
        let content_mask = self.snapped_content_mask();
        let svg_bounds = Bounds {
            origin: bounds.center()
                - Point::new(
                    ScaledPixels(tile.bounds.size.width.0 as f32 / SMOOTH_SVG_SCALE_FACTOR / 2.),
                    ScaledPixels(tile.bounds.size.height.0 as f32 / SMOOTH_SVG_SCALE_FACTOR / 2.),
                ),
            size: tile.bounds.size.map(|value| ScaledPixels(value.0 as f32 / SMOOTH_SVG_SCALE_FACTOR)),
        };
        let final_bounds =
            svg_bounds.map_origin(|value| ScaledPixels(round_half_toward_zero(value.0))).map_size(ScaledPixels::ceil);

        let sprite = MonochromeSprite {
            order: 0,
            animation: 0,
            bounds: final_bounds,
            content_mask,
            color: color.opacity(element_opacity),
            tile,
            transformation,
        };
        match animation {
            Some(animation) => self.next_frame.scene.insert_animated_sprite(sprite, animation),
            None => self.next_frame.scene.insert_primitive(sprite),
        }

        Ok(())
    }

    /// Positions and scales the image by `image_bounds`; the visible region is
    /// `bounds.intersect(&image_bounds)`, with `corner_radii` applied to `bounds`.
    pub(crate) fn paint_image(
        &mut self,
        bounds: Bounds<Pixels>,
        image_bounds: Bounds<Pixels>,
        corner_radii: Corners<Pixels>,
        data: &RenderImage,
        frame_index: usize,
        grayscale: bool,
    ) -> Result<(), Exception> {
        let visible_bounds = bounds.intersect(&image_bounds);
        if visible_bounds.size.width <= Pixels::ZERO || visible_bounds.size.height <= Pixels::ZERO {
            return Ok(());
        }
        if image_bounds.size.width <= Pixels::ZERO || image_bounds.size.height <= Pixels::ZERO {
            return Ok(());
        }

        let params = RenderImageParams { image_id: data.id, frame_index };

        let tile = self
            .sprite_atlas
            .get_or_insert_with(params.into(), &mut || {
                Ok(Some((
                    data.size(frame_index),
                    Cow::Borrowed(
                        data.as_bytes(frame_index).expect("It's the caller's job to pass a valid frame index"),
                    ),
                )))
            })?
            .expect("Callback above only returns Some");

        let visible_bounds_snapped = self.snap_bounds(visible_bounds);

        let sub_tile = if visible_bounds == image_bounds {
            tile
        } else {
            let x_offset_ratio = (visible_bounds.origin.x - image_bounds.origin.x) / image_bounds.size.width;
            let y_offset_ratio = (visible_bounds.origin.y - image_bounds.origin.y) / image_bounds.size.height;
            let width_ratio = visible_bounds.size.width / image_bounds.size.width;
            let height_ratio = visible_bounds.size.height / image_bounds.size.height;

            let tile_origin_x = tile.bounds.origin.x.0;
            let tile_origin_y = tile.bounds.origin.y.0;
            let tile_width = tile.bounds.size.width.0;
            let tile_height = tile.bounds.size.height.0;

            let sub_origin_x = tile_origin_x + (x_offset_ratio * tile_width as f32).round() as i32;
            let sub_origin_y = tile_origin_y + (y_offset_ratio * tile_height as f32).round() as i32;
            let sub_width = (width_ratio * tile_width as f32).round() as i32;
            let sub_height = (height_ratio * tile_height as f32).round() as i32;

            let max_x = tile_origin_x + tile_width;
            let max_y = tile_origin_y + tile_height;

            let clamped_origin_x = sub_origin_x.clamp(tile_origin_x, max_x);
            let clamped_origin_y = sub_origin_y.clamp(tile_origin_y, max_y);
            let clamped_width = sub_width.min(max_x - clamped_origin_x).max(0);
            let clamped_height = sub_height.min(max_y - clamped_origin_y).max(0);

            AtlasTile {
                bounds: Bounds {
                    origin: point(DevicePixels(clamped_origin_x), DevicePixels(clamped_origin_y)),
                    size: size(DevicePixels(clamped_width), DevicePixels(clamped_height)),
                },
                ..tile
            }
        };

        let content_mask = self.snapped_content_mask();
        let corner_radii = snap_corner_radii(
            corner_radii.clamp_radii_for_quad_size(visible_bounds.size),
            visible_bounds.size,
            visible_bounds_snapped.size,
            self.scale_factor(),
        );
        let opacity = self.element_opacity();

        self.next_frame.scene.insert_primitive(PolychromeSprite {
            order: 0,
            pad: 0,
            grayscale: grayscale.into(),
            bounds: visible_bounds_snapped,
            content_mask,
            corner_radii,
            tile: sub_tile,
            opacity,
        });
        Ok(())
    }

    /// Removes an image from the sprite atlas.
    pub fn drop_image(&mut self, data: &RenderImage) -> Result<(), Exception> {
        for frame_index in 0..data.frame_count() {
            let params = RenderImageParams { image_id: data.id, frame_index };

            self.sprite_atlas.remove(&params.into());
        }

        Ok(())
    }
}

/// A rectangle to be rendered in the window at the given position and size.
/// Passed as an argument [`Window::paint_quad`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct PaintQuad {
    /// The bounds of the quad within the window.
    pub bounds: Bounds<Pixels>,
    /// The radii of the quad's corners.
    corner_radii: Corners<Pixels>,
    /// The background color of the quad.
    background: Background,
    /// The widths of the quad's borders.
    pub border_widths: Edges<Pixels>,
    /// The color of the quad's borders.
    pub border_color: Hsla,
    /// The style of the quad's borders.
    border_style: BorderStyle,
}

impl PaintQuad {
    /// Sets the corner radii of the quad.
    pub fn corner_radii(self, corner_radii: impl Into<Corners<Pixels>>) -> Self {
        PaintQuad { corner_radii: corner_radii.into(), ..self }
    }
}

/// Creates a quad with the given parameters.
pub fn quad(
    bounds: Bounds<Pixels>,
    corner_radii: impl Into<Corners<Pixels>>,
    background: impl Into<Background>,
    border_widths: impl Into<Edges<Pixels>>,
    border_color: impl Into<Hsla>,
    border_style: BorderStyle,
) -> PaintQuad {
    PaintQuad {
        bounds,
        corner_radii: corner_radii.into(),
        background: background.into(),
        border_widths: border_widths.into(),
        border_color: border_color.into(),
        border_style,
    }
}

/// Creates a filled quad with the given bounds and background color.
pub fn fill(bounds: impl Into<Bounds<Pixels>>, background: impl Into<Background>) -> PaintQuad {
    PaintQuad {
        bounds: bounds.into(),
        corner_radii: (0.).into(),
        background: background.into(),
        border_widths: (0.).into(),
        border_color: transparent_black(),
        border_style: BorderStyle::default(),
    }
}

/// Creates a rectangle outline with the given bounds, border color, and a 1px border width.
pub fn outline(
    bounds: impl Into<Bounds<Pixels>>,
    border_color: impl Into<Hsla>,
    border_style: BorderStyle,
) -> PaintQuad {
    PaintQuad {
        bounds: bounds.into(),
        corner_radii: (0.).into(),
        background: transparent_black().into(),
        border_widths: (1.).into(),
        border_color: border_color.into(),
        border_style,
    }
}

#[inline]
fn round_half_toward_zero_f64(value: f64) -> f64 {
    (value.abs() - 0.5).ceil().copysign(value)
}

#[inline]
fn floor_to_device_pixel(logical: f32, scale_factor: f32) -> f32 {
    (logical * scale_factor).floor()
}

fn cover_bounds(bounds: Bounds<Pixels>, scale_factor: f32) -> Bounds<ScaledPixels> {
    let left = floor_to_device_pixel(bounds.left().0, scale_factor);
    let top = floor_to_device_pixel(bounds.top().0, scale_factor);
    // Rounding outward would turn an empty region into a 1px strip, and the blurred shadow shader
    // draws a negative-size hole like a positive one, so empty or negative sizes become zero.
    if bounds.is_empty() {
        return Bounds::new(point(ScaledPixels(left), ScaledPixels(top)), Size::default());
    }
    let right = ceil_to_device_pixel(bounds.right().0, scale_factor).max(left);
    let bottom = ceil_to_device_pixel(bounds.bottom().0, scale_factor).max(top);
    Bounds::from_corners(point(ScaledPixels(left), ScaledPixels(top)), point(ScaledPixels(right), ScaledPixels(bottom)))
}

/// Scales `corner_radii` to device pixels. Radii that fit `size` are clamped to fit `snapped_size`, since
/// rounding the edges can make the painted quad smaller. Larger radii are kept: a quad's may exceed its bounds.
fn snap_corner_radii(
    corner_radii: Corners<Pixels>,
    size: Size<Pixels>,
    snapped_size: Size<ScaledPixels>,
    scale_factor: f32,
) -> Corners<ScaledPixels> {
    let max = size.width.min(size.height) / 2.;
    let snapped_max = ScaledPixels(snapped_size.width.min(snapped_size.height).0 / 2.);
    let snap = |radius: Pixels| {
        let scaled = radius.scale(scale_factor);
        if radius <= max { scaled.min(snapped_max) } else { scaled }
    };
    Corners {
        top_left: snap(corner_radii.top_left),
        top_right: snap(corner_radii.top_right),
        bottom_right: snap(corner_radii.bottom_right),
        bottom_left: snap(corner_radii.bottom_left),
    }
}

#[cfg(test)]
mod tests {
    use exception::exception;

    use super::*;

    #[test]
    fn snap_corner_radii_fits_radii_to_the_snapped_quad() {
        // A 7.5px pill thumb snapped to 7 device px: the 3.75 radius would exceed half of it.
        let snapped = size(ScaledPixels(40.), ScaledPixels(7.));
        let radii = snap_corner_radii(Corners::all(px(3.75)), size(px(40.), px(7.5)), snapped, 1.);
        assert_eq!(radii, Corners::all(ScaledPixels(3.5)));
        // Smaller radii only scale.
        let snapped_2x = size(ScaledPixels(80.), ScaledPixels(15.));
        let radii = snap_corner_radii(Corners::all(px(2.)), size(px(40.), px(7.5)), snapped_2x, 2.);
        assert_eq!(radii, Corners::all(ScaledPixels(4.)));
        // A radius beyond the bounds was asked for as such, and is kept.
        let radii = snap_corner_radii(Corners::all(px(10.)), size(px(40.), px(7.5)), snapped, 1.);
        assert_eq!(radii, Corners::all(ScaledPixels(10.)));
    }

    fn glyph_params(glyph_id: u32) -> RenderGlyphParams {
        RenderGlyphParams {
            font_id: FontId(0),
            glyph_id: GlyphId(glyph_id),
            font_size: px(13.),
            subpixel_variant: Point::default(),
            scale_factor: 2.,
            is_emoji: false,
            dilation: 0,
        }
    }

    #[test]
    fn glyph_cache_resolves_each_glyph_once() {
        let bounds = Bounds::new(Point::default(), size(DevicePixels(8), DevicePixels(16)));
        let mut cache = GlyphCache::default();
        let mut resolved = 0;
        for _ in 0..3 {
            let entry = cache
                .get_or_insert_with(glyph_params(1), |_| {
                    resolved += 1;
                    Ok((bounds, None))
                })
                .unwrap();
            assert_eq!(entry, (bounds, None));
        }
        assert_eq!(resolved, 1);

        // A failed glyph is not cached, so it is retried.
        for _ in 0..2 {
            let result = cache.get_or_insert_with(glyph_params(2), |_| {
                resolved += 1;
                Err(exception!("no glyph"))
            });
            result.unwrap_err();
        }
        assert_eq!(resolved, 3);
    }

    #[test]
    fn glyph_cache_starts_over_when_full() {
        let mut cache = GlyphCache::default();
        for glyph_id in 0..=MAX_GLYPH_CACHE_ENTRIES as u32 {
            cache.get_or_insert_with(glyph_params(glyph_id), |_| Ok((Bounds::default(), None))).unwrap();
        }
        assert_eq!(cache.entries.len(), 1);
    }

    #[test]
    fn cover_bounds_keeps_empty_regions_empty() {
        for scale_factor in [1.0, 1.25, 1.5, 2.0] {
            for fraction in [0., 0.2, 0.5, 0.75] {
                for empty in
                    [size(px(40.), px(0.)), size(px(0.), px(20.)), size(px(0.), px(0.)), size(px(-3.), px(20.))]
                {
                    let covered =
                        cover_bounds(Bounds::new(point(px(30. + fraction), px(181. + fraction)), empty), scale_factor);
                    assert!(covered.is_empty(), "{empty:?} at {fraction} x{scale_factor}: {covered:?}");
                }
                // Positive-area regions still round outward to a superset.
                let bounds = Bounds::new(point(px(30. + fraction), px(181. + fraction)), size(px(10.2), px(0.1)));
                let covered = cover_bounds(bounds, scale_factor);
                assert!(covered.left().0 <= bounds.left().0 * scale_factor);
                assert!(covered.top().0 <= bounds.top().0 * scale_factor);
                assert!(covered.right().0 >= bounds.right().0 * scale_factor);
                assert!(covered.bottom().0 >= bounds.bottom().0 * scale_factor);
                assert!(!covered.is_empty());
            }
        }
    }

    fn recording(movable_x: bool, movable_y: bool) -> PaintRecording {
        PaintRecording {
            scene: crate::Scene::default().record(0).unwrap(),
            ui_texts: Vec::new(),
            content_mask: ContentMask { bounds: Bounds::new(point(px(0.), px(0.)), size(px(100.), px(100.))) },
            opacity: 1.,
            scale_factor: 2.,
            movable_x,
            movable_y,
        }
    }

    #[test]
    fn replay_offset_allows_whole_device_pixel_moves() {
        let recorded = recording(true, true);
        let mask = recorded.content_mask;
        let replay = |mask, opacity, scale, y| recorded.replay_offset(mask, opacity, scale, point(px(0.), px(y)));
        assert_eq!(replay(mask, 1., 2., 0.), Some(point(ScaledPixels(0.), ScaledPixels(0.))));
        assert_eq!(replay(mask, 1., 2., -20.5), Some(point(ScaledPixels(0.), ScaledPixels(-41.))));
        // Half a device pixel would land glyphs on other pixels than painting does.
        assert_eq!(replay(mask, 1., 2., 20.25), None);
        assert_eq!(replay(mask, 0.5, 2., 0.), None);
        assert_eq!(replay(mask, 1., 1., 0.), None);
        let narrower = ContentMask { bounds: Bounds::new(point(px(0.), px(0.)), size(px(90.), px(100.))) };
        assert_eq!(replay(narrower, 1., 2., 0.), None);
    }

    #[test]
    fn replay_offset_keeps_a_clipped_recording_in_place() {
        // Clipped on the right only, like a long line: it still scrolls vertically.
        let recorded = recording(false, true);
        let mask = recorded.content_mask;
        assert!(recorded.replay_offset(mask, 1., 2., point(px(0.), px(0.))).is_some());
        assert!(recorded.replay_offset(mask, 1., 2., point(px(0.), px(20.))).is_some());
        assert!(recorded.replay_offset(mask, 1., 2., point(px(10.), px(0.))).is_none());
        let recorded = recording(true, false);
        assert!(recorded.replay_offset(mask, 1., 2., point(px(0.), px(20.))).is_none());
        assert!(recorded.replay_offset(mask, 1., 2., point(px(10.), px(0.))).is_some());
    }
}
