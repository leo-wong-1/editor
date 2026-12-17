use std::borrow::Cow;
use std::char;
use std::convert::TryFrom as _;
use std::ffi::c_void;
use std::ptr;
use std::ptr::NonNull;
use std::slice;
use std::sync::OnceLock;

use exception::Exception;
use exception::exception;
use gpui::Bounds;
use gpui::DevicePixels;
use gpui::Font;
use gpui::FontFeatures;
use gpui::FontId;
use gpui::FontMetrics;
use gpui::FontRun;
use gpui::GlyphId;
use gpui::Hsla;
use gpui::LineLayout;
use gpui::Pixels;
use gpui::PlatformTextSystem;
use gpui::RenderGlyphParams;
use gpui::Rgba;
use gpui::SUBPIXEL_VARIANTS_X;
use gpui::ShapedGlyph;
use gpui::ShapedRun;
use gpui::SharedString;
use gpui::Size;
use gpui::point;
use gpui::px;
use gpui::size;
use gpui::swap_rgba_pa_to_bgra;
use objc2_core_foundation::CFArray;
use objc2_core_foundation::CFDictionary;
use objc2_core_foundation::CFMutableAttributedString;
use objc2_core_foundation::CFNumber;
use objc2_core_foundation::CFPreferencesCopyAppValue;
use objc2_core_foundation::CFRange;
use objc2_core_foundation::CFRetained;
use objc2_core_foundation::CFString;
use objc2_core_foundation::CFType;
use objc2_core_foundation::CGFloat;
use objc2_core_foundation::CGPoint;
use objc2_core_foundation::kCFPreferencesCurrentApplication;
use objc2_core_graphics::CGBitmapContextCreate;
use objc2_core_graphics::CGColorSpace;
use objc2_core_graphics::CGContext;
use objc2_core_graphics::CGGlyph;
use objc2_core_graphics::CGImageAlphaInfo;
use objc2_core_graphics::CGTextDrawingMode;
use objc2_core_text::CTFont;
use objc2_core_text::CTFontOrientation;
use objc2_core_text::CTLine;
use objc2_core_text::CTRun;
use objc2_core_text::kCTFontAttributeName;
use parking_lot::Mutex;
use parking_lot::RwLock;
use parking_lot::RwLockUpgradableReadGuard;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use smallvec::SmallVec;

use crate::font;
use crate::font::SyncFont;
use crate::open_type::apply_features;

/// Apple text system using CoreText for font shaping.
// lint: expect(unused_pub) used by test/gpui_test, which checks the cache over CoreText
pub struct AppleTextSystem(RwLock<AppleTextSystemState>);

#[derive(Clone, PartialEq, Eq, Hash)]
struct FontKey {
    font_family: SharedString,
    font_features: FontFeatures,
}

struct AppleTextSystemState {
    memory_fonts: Vec<SyncFont>,
    fonts: Vec<SyncFont>,
    font_selections: FxHashMap<Font, FontId>,
    font_ids_by_postscript_name: FxHashMap<String, FontId>,
    font_ids_by_font_key: FxHashMap<FontKey, SmallVec<[FontId; 4]>>,
    /// Indexed by font id: whether the font has color glyph tables.
    has_color_glyphs: Vec<bool>,
    /// Core Text rebuilds its glyph advance cache for every new `CTFont`, so layout, glyph
    /// measurement and drawing share sized fonts instead of making one per run or glyph.
    sized_fonts: Mutex<FxHashMap<(FontId, u32), SyncFont>>,
}

/// Whether glyphs take the color raster path: the font has `COLR`, `CBDT` or `sbix` tables.
/// Detection is per font, so a font mixing color and monochrome glyphs draws both in color.
fn has_color_glyphs(font: &CTFont) -> bool {
    [*b"COLR", *b"CBDT", *b"sbix"].into_iter().any(|tag| unsafe { font.has_table(u32::from_be_bytes(tag)) })
}

/// Pixel bounds of a glyph drawn with `font` at `scale_factor`, origin at the top left. `font` is
/// the sized font that draws it: optical sizing changes outlines, so scaled base bounds can clip.
fn raster_bounds(font: &CTFont, glyph_id: u32, scale_factor: f32) -> Bounds<DevicePixels> {
    let mut glyph = glyph_id as CGGlyph;
    let rect = unsafe {
        font.bounding_rects_for_glyphs(CTFontOrientation::Default, NonNull::from(&mut glyph), ptr::null_mut(), 1)
    };
    // Core Text's y axis points up.
    let scale = f64::from(scale_factor);
    let left = (rect.origin.x * scale).floor() as i32;
    let top = (-(rect.origin.y + rect.size.height) * scale).floor() as i32;
    let right = ((rect.origin.x + rect.size.width) * scale).ceil() as i32;
    let bottom = (-rect.origin.y * scale).ceil() as i32;
    Bounds {
        origin: point(DevicePixels(left), DevicePixels(top)),
        size: size(DevicePixels(right - left), DevicePixels(bottom - top)),
    }
}

/// Font sizes can animate, so the sized font cache is cleared rather than left to grow.
const MAX_SIZED_FONTS: usize = 256;

impl AppleTextSystem {
    /// Create a new AppleTextSystem.
    // lint: expect(unused_pub) used by test/gpui_test, which checks the cache over CoreText
    pub fn new() -> Self {
        Self(RwLock::new(AppleTextSystemState {
            memory_fonts: Vec::new(),
            fonts: Vec::new(),
            font_selections: FxHashMap::default(),
            font_ids_by_postscript_name: FxHashMap::default(),
            font_ids_by_font_key: FxHashMap::default(),
            has_color_glyphs: Vec::new(),
            sized_fonts: Mutex::default(),
        }))
    }
}

impl Default for AppleTextSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl PlatformTextSystem for AppleTextSystem {
    fn font_id(&self, font: &Font) -> Result<FontId, Exception> {
        let lock = self.0.upgradable_read();
        if let Some(font_id) = lock.font_selections.get(font) {
            Ok(*font_id)
        } else {
            let mut lock = RwLockUpgradableReadGuard::upgrade(lock);
            let font_key = FontKey { font_family: font.family.clone(), font_features: font.features.clone() };
            let candidates = if let Some(font_ids) = lock.font_ids_by_font_key.get(&font_key) {
                font_ids.as_slice()
            } else {
                let font_ids = lock.load_family(&font.family, &font.features)?;
                lock.font_ids_by_font_key.insert(font_key.clone(), font_ids);
                lock.font_ids_by_font_key[&font_key].as_ref()
            };

            // `load_family` only registers fonts that have properties.
            let candidate_properties = candidates
                .iter()
                .map(|font_id| font::properties(&lock.fonts[font_id.0]))
                .collect::<Option<SmallVec<[_; 4]>>>()
                .ok_or_else(|| exception!("font in family {:?} has no traits", font.family))?;

            let ix = font::find_best_match(&candidate_properties, font.style, font.weight)
                .ok_or_else(|| exception!("no font in family {:?}", font.family))?;

            let font_id = candidates[ix];
            lock.font_selections.insert(font.clone(), font_id);
            Ok(font_id)
        }
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        font::metrics(&self.0.read().fonts[font_id.0])
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>, Exception> {
        Ok(self.0.read().advance(font_id, glyph_id))
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        self.0.read().glyph_for_char(font_id, ch)
    }

    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>, Exception> {
        Ok(self.0.read().raster_bounds(params))
    }

    fn rasterize_glyph(
        &self,
        glyph_id: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>), Exception> {
        self.0.read().rasterize_glyph(glyph_id, raster_bounds)
    }

    fn layout_line(&self, text: &str, font_size: Pixels, font_runs: &[FontRun]) -> LineLayout {
        self.0.write().layout_line(text, font_size, font_runs)
    }

    fn glyph_dilation_for_color(&self, color: Hsla) -> u8 {
        // With font smoothing, CoreGraphics thickens strokes by the foreground luminance; this
        // replicates its choice of dilation level.
        if !font_smoothing_allowed_by_user() {
            return 0;
        }
        let rgba: Rgba = color.into();
        let luminance = 0.2126 * rgba.r + 0.7152 * rgba.g + 0.0722 * rgba.b;
        let level = ((4.0 * luminance) + 0.5).floor() as i32;
        level.clamp(0, 4) as u8
    }
}

fn font_smoothing_allowed_by_user() -> bool {
    static ALLOWED: OnceLock<bool> = OnceLock::new();
    *ALLOWED.get_or_init(|| {
        let key = CFString::from_static_str("AppleFontSmoothing");
        let Some(value) = CFPreferencesCopyAppValue(&key, unsafe { kCFPreferencesCurrentApplication }) else {
            return true;
        };
        let Ok(number) = value.downcast::<CFNumber>() else {
            return true;
        };
        // Only an explicit value of `0` means that font smoothing is disabled.
        number.as_i64() != Some(0)
    })
}

impl AppleTextSystemState {
    fn load_family(&mut self, name: &str, features: &FontFeatures) -> Result<SmallVec<[FontId; 4]>, Exception> {
        let name = gpui::font_name_with_fallbacks(name, ".AppleSystemUIFont");

        let mut font_ids = SmallVec::new();
        let mut postscript_names_seen = FxHashSet::default();
        let memory_fonts: Vec<CFRetained<CTFont>> = self
            .memory_fonts
            .iter()
            .filter(|font| unsafe { font.family_name() }.to_string() == name)
            .map(|font| font.0.clone())
            .collect();
        let family = if memory_fonts.is_empty() { font::family_fonts(name)? } else { memory_fonts };
        for mut font in family {
            apply_features(&mut font, features);
            // Text measurement in the editor relies on the 'm' glyph.
            let display_name = unsafe { font.display_name() }.to_string();
            let postscript_name = unsafe { font.post_script_name() }.to_string();
            if font::glyph_for_char(&font, 'm').is_none() {
                log::warn!("font '{display_name}' has no 'm' character and was not loaded");
                continue;
            }

            if font::properties(&font).is_none() {
                log::error!("Failed to read traits for font {display_name:?} (PostScript name {postscript_name:?})");
                continue;
            }

            // Dedup per call, not against `font_ids_by_postscript_name`: a family reloaded under
            // another `FontKey` would otherwise end up with empty `font_ids` (issue #55472).
            if !postscript_names_seen.insert(postscript_name.clone()) {
                log::warn!(
                    "skipping duplicate font {display_name:?} with PostScript name {postscript_name:?} \
                     in family {name:?}",
                );
                continue;
            }
            let font_id = FontId(self.fonts.len());
            font_ids.push(font_id);
            self.font_ids_by_postscript_name.insert(postscript_name, font_id);
            self.has_color_glyphs.push(has_color_glyphs(&font));
            self.fonts.push(SyncFont(font));
        }
        Ok(font_ids)
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Size<f32> {
        font::advance(&self.fonts[font_id.0], glyph_id.0)
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        font::glyph_for_char(&self.fonts[font_id.0], ch).map(GlyphId)
    }

    fn id_for_native_font(&mut self, requested_font: &CTFont) -> FontId {
        let postscript_name = unsafe { requested_font.post_script_name() }.to_string();
        if let Some(font_id) = self.font_ids_by_postscript_name.get(&postscript_name) {
            *font_id
        } else {
            let font_id = FontId(self.fonts.len());
            self.font_ids_by_postscript_name.insert(postscript_name, font_id);
            let graphics_font = unsafe { requested_font.graphics_font(ptr::null_mut()) };
            let font = font::from_core_graphics_font(&graphics_font);
            self.has_color_glyphs.push(has_color_glyphs(&font));
            self.fonts.push(SyncFont(font));
            font_id
        }
    }

    fn is_emoji(&self, font_id: FontId) -> bool {
        self.has_color_glyphs[font_id.0]
    }

    fn raster_bounds(&self, params: &RenderGlyphParams) -> Bounds<DevicePixels> {
        let font = self.sized_font(params.font_id, params.font_size);
        let bounds = raster_bounds(&font, params.glyph_id.0, params.scale_factor);

        // Expand the bounds by 1 pixel on each side to give CG room for anti-aliasing.
        bounds.dilate(DevicePixels(1))
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        glyph_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>), Exception> {
        if glyph_bounds.size.width.0 == 0 || glyph_bounds.size.height.0 == 0 {
            return Err(exception!("glyph bounds are empty"));
        }
        // Add an extra pixel when the subpixel variant isn't zero to make room for anti-aliasing.
        let mut bitmap_size = glyph_bounds.size;
        if params.subpixel_variant.x > 0 {
            bitmap_size.width += DevicePixels(1);
        }
        if params.subpixel_variant.y > 0 {
            bitmap_size.height += DevicePixels(1);
        }
        let bitmap_size = bitmap_size;

        let mut bytes;

        let (bytes_per_pixel, color_space, alpha_info) = if params.is_emoji {
            (4, CGColorSpace::new_device_rgb(), CGImageAlphaInfo::PremultipliedLast)
        } else {
            (1, CGColorSpace::new_device_gray(), CGImageAlphaInfo::Only)
        };
        let width = bitmap_size.width.0 as usize;
        let height = bitmap_size.height.0 as usize;
        bytes = vec![0; width * bytes_per_pixel * height];
        let cx = unsafe {
            CGBitmapContextCreate(
                bytes.as_mut_ptr().cast::<c_void>(),
                width,
                height,
                8,
                width * bytes_per_pixel,
                color_space.as_deref(),
                alpha_info.0,
            )
        }
        .ok_or_else(|| exception!("failed to create a glyph bitmap context"))?;

        // Move the origin to bottom left and account for scaling, this
        // makes drawing text consistent with `raster_bounds`.
        CGContext::translate_ctm(
            Some(&cx),
            -glyph_bounds.origin.x.0 as CGFloat,
            (glyph_bounds.origin.y.0 + glyph_bounds.size.height.0) as CGFloat,
        );
        CGContext::scale_ctm(Some(&cx), params.scale_factor as CGFloat, params.scale_factor as CGFloat);

        let subpixel_shift = params.subpixel_variant.map(|v| v as f32 / SUBPIXEL_VARIANTS_X as f32);
        CGContext::set_text_drawing_mode(Some(&cx), CGTextDrawingMode::Fill);
        CGContext::set_allows_antialiasing(Some(&cx), true);
        CGContext::set_should_antialias(Some(&cx), true);
        CGContext::set_allows_font_subpixel_positioning(Some(&cx), true);
        CGContext::set_should_subpixel_position_fonts(Some(&cx), true);
        CGContext::set_allows_font_subpixel_quantization(Some(&cx), false);
        CGContext::set_should_subpixel_quantize_fonts(Some(&cx), false);

        if params.dilation > 0 {
            let luminance = params.dilation as f64 * 0.25;
            CGContext::set_should_smooth_fonts(Some(&cx), true);
            CGContext::set_gray_fill_color(Some(&cx), luminance, 1.0);
        } else {
            CGContext::set_gray_fill_color(Some(&cx), 0.0, 1.0);
        }
        let mut glyph = params.glyph_id.0 as CGGlyph;
        let mut position = CGPoint::new(
            (subpixel_shift.x / params.scale_factor) as CGFloat,
            (subpixel_shift.y / params.scale_factor) as CGFloat,
        );
        let font = self.sized_font(params.font_id, params.font_size);
        unsafe {
            font.draw_glyphs(NonNull::from(&mut glyph), NonNull::from(&mut position), 1, &cx);
        }

        if params.is_emoji {
            // Convert from RGBA with premultiplied alpha to BGRA with straight alpha.
            for pixel in bytes.as_chunks_mut::<4>().0 {
                swap_rgba_pa_to_bgra(pixel);
            }
        }

        Ok((bitmap_size, bytes))
    }

    fn sized_font(&self, font_id: FontId, size: Pixels) -> SyncFont {
        let key = (font_id, f32::from(size).to_bits());
        let mut sized_fonts = self.sized_fonts.lock();
        if let Some(font) = sized_fonts.get(&key) {
            return font.clone();
        }
        if sized_fonts.len() >= MAX_SIZED_FONTS {
            sized_fonts.clear();
        }
        let font =
            SyncFont(unsafe { self.fonts[font_id.0].copy_with_attributes(f32::from(size).into(), ptr::null(), None) });
        sized_fonts.insert(key, font.clone());
        font
    }

    fn layout_line(&mut self, text: &str, font_size: Pixels, font_runs: &[FontRun]) -> LineLayout {
        // Construct the attributed string, converting UTF8 ranges to UTF16 ranges.
        let string = CFMutableAttributedString::new(None, 0).expect("failed to create an attributed string");
        let mut max_ascent = 0.0_f32;
        let mut max_descent = 0.0_f32;

        {
            let mut text = text;
            // Alternate text runs get a hair larger size so CoreText doesn't merge them into ligatures;
            // the first keeps its exact size, as SF tracks by exact point size.
            let mut break_ligature = false;
            for run in font_runs {
                let text_run;
                (text_run, text) = text.split_at(run.len);

                let utf16_start = string.length(); // insert at end of string
                // note: replace_string may silently ignore codepoints it dislikes (e.g., BOM at start of string)
                unsafe {
                    CFMutableAttributedString::replace_string(
                        Some(&string),
                        CFRange::new(utf16_start, 0),
                        Some(&CFString::from_str(text_run)),
                    );
                }
                let utf16_end = string.length();

                let length = utf16_end - utf16_start;
                let cf_range = CFRange::new(utf16_start, length);
                let font = &self.fonts[run.font_id.0];

                let font_metrics = font::metrics(font);
                let font_scale = f32::from(font_size) / font_metrics.units_per_em as f32;
                max_ascent = max_ascent.max(font_metrics.ascent * font_scale);
                max_descent = max_descent.max(-font_metrics.descent * font_scale);

                let font_size = if break_ligature { px(f32::from(font_size).next_up()) } else { font_size };
                let font = self.sized_font(run.font_id, font_size);
                unsafe {
                    CFMutableAttributedString::set_attribute(
                        Some(&string),
                        cf_range,
                        Some(kCTFontAttributeName),
                        Some(&*font.0),
                    );
                }
                if length > 0 {
                    break_ligature = !break_ligature;
                }
            }
        }
        // Retrieve the glyphs from the shaped line, converting UTF16 offsets to UTF8 offsets.
        let line = unsafe { CTLine::with_attributed_string(string.as_ref()) };
        // SAFETY: Core Text documents the glyph runs as an array of `CTRun`s.
        let glyph_runs: CFRetained<CFArray<CTRun>> = unsafe { CFRetained::cast_unchecked(line.glyph_runs()) };
        let mut runs = <Vec<ShapedRun>>::with_capacity(glyph_runs.len());
        let mut ix_converter = StringIndexConverter::new(text);
        for run in glyph_runs.iter() {
            // SAFETY: Run attributes are keyed by attribute name strings.
            let attributes: CFRetained<CFDictionary<CFString, CFType>> =
                unsafe { CFRetained::cast_unchecked(run.attributes()) };
            let font = attributes
                .get(unsafe { kCTFontAttributeName })
                .and_then(|font| font.downcast::<CTFont>().ok())
                .expect("Core Text runs always carry a font");
            let font_id = self.id_for_native_font(&font);

            let glyph_count = usize::try_from(unsafe { run.glyph_count() }).unwrap_or(0);
            let glyphs = match runs.last_mut() {
                Some(run) if run.font_id == font_id => &mut run.glyphs,
                _ => {
                    runs.push(ShapedRun { font_id, glyphs: Vec::with_capacity(glyph_count) });
                    &mut runs.last_mut().expect("run was just pushed").glyphs
                }
            };
            let run_glyphs = unsafe { run_values(&run, glyph_count, CTRun::glyphs_ptr, CTRun::glyphs) };
            let run_positions = unsafe { run_values(&run, glyph_count, CTRun::positions_ptr, CTRun::positions) };
            let run_string_indices =
                unsafe { run_values(&run, glyph_count, CTRun::string_indices_ptr, CTRun::string_indices) };
            for ((&glyph_id, position), &glyph_utf16_ix) in
                run_glyphs.iter().zip(run_positions.iter()).zip(run_string_indices.iter())
            {
                let glyph_utf16_ix = usize::try_from(glyph_utf16_ix).expect("glyph index is non-negative");
                if ix_converter.utf16_ix > glyph_utf16_ix {
                    // We cannot reuse current index converter, as it can only seek forward. Restart the search.
                    ix_converter = StringIndexConverter::new(text);
                }
                ix_converter.advance_to_utf16_ix(glyph_utf16_ix);
                glyphs.push(ShapedGlyph {
                    id: GlyphId(glyph_id as u32),
                    position: point(position.x as f32, position.y as f32).map(px),
                    index: ix_converter.utf8_ix,
                    is_emoji: self.is_emoji(font_id),
                });
            }
        }
        let width = unsafe { line.typographic_bounds(ptr::null_mut(), ptr::null_mut(), ptr::null_mut()) };
        LineLayout {
            runs,
            font_size,
            width: (width as f32).into(),
            ascent: max_ascent.into(),
            descent: max_descent.into(),
            len: text.len(),
        }
    }
}

#[derive(Debug, Clone)]
struct StringIndexConverter<'a> {
    text: &'a str,
    /// Index in UTF-8 bytes.
    utf8_ix: usize,
    /// Index in UTF-16 code units.
    utf16_ix: usize,
}

impl<'a> StringIndexConverter<'a> {
    const fn new(text: &'a str) -> Self {
        Self { text, utf8_ix: 0, utf16_ix: 0 }
    }

    fn advance_to_utf16_ix(&mut self, utf16_target: usize) {
        for (ix, c) in self.text[self.utf8_ix..].char_indices() {
            if self.utf16_ix >= utf16_target {
                self.utf8_ix += ix;
                return;
            }
            self.utf16_ix += c.len_utf16();
        }
        self.utf8_ix = self.text.len();
    }
}

/// # Safety
/// `count` must be the run's glyph count, and `ptr` and `copy` a matching pair of `CTRun` accessors.
unsafe fn run_values<T: Copy + Default>(
    run: &CTRun,
    count: usize,
    ptr: unsafe fn(&CTRun) -> *const T,
    copy: unsafe fn(&CTRun, CFRange, NonNull<T>),
) -> Cow<'_, [T]> {
    let values = unsafe { ptr(run) };
    if !values.is_null() {
        // SAFETY: A non-null buffer holds all `count` values and lives as long as the run.
        return Cow::Borrowed(unsafe { slice::from_raw_parts(values, count) });
    }
    let mut values = vec![T::default(); count];
    if let Some(buffer) = NonNull::new(values.as_mut_ptr()) {
        // A zero-length range copies the whole run.
        unsafe {
            copy(run, CFRange::new(0, 0), buffer);
        }
    }
    Cow::Owned(values)
}

#[cfg(test)]
mod tests {
    use gpui::FontRun;
    use gpui::PlatformTextSystem as _;
    use gpui::Point;
    use gpui::RenderGlyphParams;
    use gpui::font;
    use gpui::px;
    use objc2_core_foundation::CFRetained;

    use super::AppleTextSystem;
    use super::MAX_SIZED_FONTS;
    use super::has_color_glyphs;
    use crate::font::family_fonts;

    #[test]
    fn has_color_glyphs_reads_font_tables() {
        assert!(family_fonts("Apple Color Emoji").unwrap().iter().all(|font| has_color_glyphs(font)));
        assert!(!family_fonts("Menlo").unwrap().iter().any(|font| has_color_glyphs(font)));
    }

    #[test]
    fn raster_bounds_enclose_the_ink_of_an_optically_sized_font() {
        let fonts = AppleTextSystem::new();
        let font_id = fonts.font_id(&font(".SystemUIFont")).unwrap();
        for (ch, font_size) in [('o', 30.), ('o', 128.), ('0', 256.), ('j', 64.)] {
            let params = RenderGlyphParams {
                font_id,
                glyph_id: fonts.glyph_for_char(font_id, ch).unwrap(),
                font_size: px(font_size),
                subpixel_variant: Point::default(),
                scale_factor: 2.,
                is_emoji: false,
                dilation: 0,
            };
            let bounds = fonts.glyph_raster_bounds(&params).unwrap();
            let (size, pixels) = fonts.rasterize_glyph(&params, bounds).unwrap();
            assert_eq!(size, bounds.size);
            let (width, height) = (size.width.0 as usize, size.height.0 as usize);
            // The bounds leave a pixel for antialiasing, so ink on an edge means it was cut off.
            let on_edge = |ix: usize| {
                ix.is_multiple_of(width) || ix % width == width - 1 || ix / width == 0 || ix / width == height - 1
            };
            let cut = pixels.iter().enumerate().filter(|&(ix, &alpha)| alpha >= 128 && on_edge(ix)).count();
            assert_eq!(cut, 0, "{ch:?} at {font_size}px: {cut} inked edge pixels in {bounds:?}");
        }
    }

    #[test]
    fn layout_line_reuses_sized_fonts() {
        let fonts = AppleTextSystem::new();
        let font_id = fonts.font_id(&font("Menlo")).unwrap();
        let runs = [FontRun { font_id, len: 2 }, FontRun { font_id, len: 3 }];
        let sized_fonts = || {
            let state = fonts.0.read();
            let mut sized: Vec<_> =
                state.sized_fonts.lock().iter().map(|(key, font)| (*key, CFRetained::as_ptr(&font.0))).collect();
            sized.sort_by_key(|((font_id, size), _)| (font_id.0, *size));
            sized
        };
        fonts.layout_line("fi fl", px(16.), &runs);
        let first = sized_fonts();
        fonts.layout_line("fi fl", px(16.), &runs);

        // The exact size, and its `next_up()` neighbour for the second run.
        assert_eq!(first.len(), 2);
        assert_eq!(sized_fonts(), first);
    }

    #[test]
    fn layout_line_bounds_its_sized_fonts() {
        let fonts = AppleTextSystem::new();
        let font_id = fonts.font_id(&font("Menlo")).unwrap();
        for step in 0..MAX_SIZED_FONTS + 10 {
            fonts.layout_line("a", px(10. + step as f32 / 64.), &[FontRun { font_id, len: 1 }]);
        }
        assert!(fonts.0.read().sized_fonts.lock().len() <= MAX_SIZED_FONTS);
    }
}
