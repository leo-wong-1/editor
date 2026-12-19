use std::hash::Hash;
use std::sync::Arc;
use std::sync::LazyLock;

use exception::Exception;
use exception::exception;
use image::Frame;
use resvg::tiny_skia::Pixmap;
use resvg::tiny_skia::Transform;
use skrifa::MetadataProvider as _;
use smallvec::SmallVec;
use usvg::FontData;
use usvg::FontKey;
use usvg::FontdbResolver;
use usvg::fontdb::Database;
use usvg::fontdb::Family;
use usvg::fontdb::ID;
use usvg::fontdb::Stretch;
use usvg::fontdb::Style;
use usvg::fontdb::Weight;

use crate::DevicePixels;
use crate::IsZero as _;
use crate::Pixels;
use crate::RenderImage;
use crate::SharedString;
use crate::Size;
use crate::px;
use crate::swap_rgba_pa_to_bgra;

const EMOJI_FONT_FAMILIES: &[&str] = &["Apple Color Emoji", ".AppleColorEmojiUI"];

fn is_emoji_presentation(c: char) -> bool {
    static EMOJI_PRESENTATION_REGEX: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new("\\p{Emoji_Presentation}").expect("emoji regex is valid"));
    let mut buf = [0_u8; 4];
    EMOJI_PRESENTATION_REGEX.is_match(c.encode_utf8(&mut buf))
}

fn font_has_char(db: &Database, id: ID, ch: char) -> bool {
    db.with_face_data(id, |font_data, face_index| {
        skrifa::FontRef::from_index(font_data, face_index).is_ok_and(|font| font.charmap().map(ch).is_some())
    })
    .unwrap_or(false)
}

fn select_emoji_font(ch: char, fonts: &[ID], db: &Database, families: &[&str]) -> Option<ID> {
    for family_name in families {
        let query = usvg::fontdb::Query {
            families: &[Family::Name(family_name)],
            weight: Weight(400),
            stretch: Stretch::Normal,
            style: Style::Normal,
        };

        let Some(id) = db.query(&query) else {
            continue;
        };

        if fonts.contains(&id) || !font_has_char(db, id, ch) {
            continue;
        }

        return Some(id);
    }

    None
}

struct SystemFonts {
    db: Arc<Database>,
    ids: Vec<ID>,
}

static SYSTEM_FONTS: LazyLock<SystemFonts> = LazyLock::new(|| {
    let mut db = Database::new();
    db.load_system_fonts();
    let ids = db.faces().map(|face| face.id).collect();
    SystemFonts { db: Arc::new(db), ids }
});

/// Loads system fonts on first use. Keys are indices into `SystemFonts::ids`, matching the keys
/// `FontdbResolver` assigns, so selection can delegate to it.
struct SystemFontResolver {
    fontdb: FontdbResolver,
}

impl SystemFontResolver {
    fn new() -> Self {
        Self { fontdb: FontdbResolver::new(|| Arc::clone(&SYSTEM_FONTS.db)) }
    }

    fn key(id: ID) -> Option<FontKey> {
        let index = SYSTEM_FONTS.ids.iter().position(|&candidate| candidate == id)?;
        Some(FontKey(index as u64))
    }
}

impl usvg::FontResolver for SystemFontResolver {
    fn select_font(&self, font: &usvg::Font) -> Option<FontKey> {
        if let Some(key) = self.fontdb.select_font(font) {
            return Some(key);
        }
        // fontdb doesn't recognize CSS system font keywords like "system-ui"
        // or "ui-sans-serif", so fall back to sans-serif before any face.
        let db = &SYSTEM_FONTS.db;
        let sans_query = usvg::fontdb::Query { families: &[Family::SansSerif], ..Default::default() };
        let id = db.query(&sans_query).or_else(|| db.faces().next().map(|f| f.id))?;
        Self::key(id)
    }

    fn select_fallback(&self, ch: char, font: &usvg::Font, used: &[FontKey]) -> Option<FontKey> {
        if is_emoji_presentation(ch) {
            let fonts = &SYSTEM_FONTS;
            let used_ids =
                used.iter().filter_map(|key| fonts.ids.get(usize::try_from(key.0).ok()?).copied()).collect::<Vec<_>>();
            if let Some(id) = select_emoji_font(ch, &used_ids, &fonts.db, EMOJI_FONT_FAMILIES) {
                return Self::key(id);
            }
        }
        self.fontdb.select_fallback(ch, font, used)
    }

    fn load(&self, key: FontKey) -> Option<FontData> {
        self.fontdb.load(key)
    }
}

/// When rendering SVGs, we render them at twice the size to get a higher-quality result.
pub const SMOOTH_SVG_SCALE_FACTOR: f32 = 2.;

#[derive(Clone, PartialEq, Hash, Eq)]
pub struct RenderSvgParams {
    pub(crate) path: SharedString,
    pub(crate) size: Size<DevicePixels>,
}

#[derive(Clone)]
/// A struct holding everything necessary to render SVGs.
pub struct SvgRenderer {
    usvg_options: Arc<usvg::Options>,
    font_resolver: Arc<SystemFontResolver>,
}

/// Retain this to rasterize at several scales: parsing resolves fonts and converts text to paths,
/// which is costly.
pub struct ParsedSvg(usvg::Tree);

impl ParsedSvg {
    /// The SVG viewport at its authored size, in logical pixels.
    pub fn size(&self) -> Size<Pixels> {
        let size = self.0.size();
        Size::new(px(size.width()), px(size.height()))
    }
}

impl Default for SvgRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl SvgRenderer {
    /// Creates a new SVG renderer.
    pub(crate) fn new() -> Self {
        Self { usvg_options: Arc::new(usvg::Options::default()), font_resolver: Arc::new(SystemFontResolver::new()) }
    }

    /// Parses SVG data into a [`ParsedSvg`] that can be rasterized at any scale.
    pub fn parse_svg(&self, bytes: &[u8]) -> Result<ParsedSvg, usvg::Error> {
        self.parse_tree(bytes).map(ParsedSvg)
    }

    fn parse_tree(&self, bytes: &[u8]) -> Result<usvg::Tree, usvg::Error> {
        let resolvers = usvg::Resolvers { font: &*self.font_resolver, ..Default::default() };
        usvg::Tree::from_data(bytes, &self.usvg_options, &resolvers)
    }

    /// Rasterizes a parsed SVG at `scale_factor` times its authored size, smoothed by
    /// [`SMOOTH_SVG_SCALE_FACTOR`].
    pub fn render_parsed(&self, svg: &ParsedSvg, scale_factor: f32) -> Result<Arc<RenderImage>, usvg::Error> {
        let pixmap = rasterize_tree(&svg.0, scale_factor * SMOOTH_SVG_SCALE_FACTOR)?;
        let mut buffer = image::ImageBuffer::from_raw(pixmap.width(), pixmap.height(), pixmap.take())
            .expect("pixmap size matches its buffer");

        for pixel in buffer.as_chunks_mut::<4>().0 {
            swap_rgba_pa_to_bgra(pixel);
        }

        let mut image = RenderImage::new(SmallVec::from_const([Frame::new(buffer)]));
        image.scale_factor = SMOOTH_SVG_SCALE_FACTOR;
        Ok(Arc::new(image))
    }

    pub(crate) fn render_alpha_mask(
        &self,
        params: &RenderSvgParams,
        bytes: &[u8],
    ) -> Result<(Size<DevicePixels>, Vec<u8>), Exception> {
        if !(!params.size.is_zero()) {
            return Err(exception!("can't render at a zero size"));
        }
        // The mask is as wide as asked and keeps the SVG's aspect ratio.
        let tree = self.parse_tree(bytes)?;
        let pixmap = rasterize_tree(&tree, i32::from(params.size.width) as f32 / tree.size().width())?;

        // Convert the pixmap's pixels into an alpha mask.
        let size = Size::new(DevicePixels(pixmap.width().cast_signed()), DevicePixels(pixmap.height().cast_signed()));
        let alpha_mask = pixmap.pixels().iter().map(|p| p.alpha()).collect::<Vec<_>>();
        Ok((size, alpha_mask))
    }
}

fn rasterize_tree(tree: &usvg::Tree, scale: f32) -> Result<Pixmap, usvg::Error> {
    // Cap the size of the rendered pixmap to avoid texture allocation panics
    // Related issue: #56466
    const MAX_SIZE: f32 = 8192.0;

    let svg_size = tree.size();
    let mut width = svg_size.width() * scale;
    let mut height = svg_size.height() * scale;

    if width > MAX_SIZE {
        log::warn!("Attempted to render pixmap where width ({width}) > MAX_SIZE ({MAX_SIZE})");
    }
    if height > MAX_SIZE {
        log::warn!("Attempted to render pixmap where height ({height}) > MAX_SIZE ({MAX_SIZE})");
    }
    let scale = (MAX_SIZE / width).min(MAX_SIZE / height).min(1.0);
    width *= scale;
    height *= scale;
    // Whole pixels, at least one, so the transform below maps the far edge inside the pixmap.
    if width > 0.0 && height > 0.0 {
        width = width.floor().max(1.0);
        height = height.floor().max(1.0);
    }

    // Render the SVG to a pixmap with the specified width and height.
    let mut pixmap = Pixmap::new(width as u32, height as u32).ok_or(usvg::Error::InvalidSize)?;

    let transform = Transform::from_scale(width / svg_size.width(), height / svg_size.height());

    resvg::render(tree, transform, &mut pixmap.as_mut());

    Ok(pixmap)
}

#[cfg(test)]
mod tests {
    use usvg::FontKey;
    use usvg::FontResolver as _;
    use usvg::fontdb::Database;
    use usvg::fontdb::Family;
    use usvg::fontdb::Query;

    use super::SYSTEM_FONTS;
    use super::SystemFontResolver;
    use super::font_has_char;
    use super::rasterize_tree;

    fn tree(svg: &str) -> usvg::Tree {
        usvg::Tree::from_str(svg, &usvg::Options::default(), &usvg::Resolvers::default()).unwrap()
    }

    #[test]
    fn rasterize_tree_keeps_the_far_edge_in_whole_pixels() {
        // Capped to 8192 tall the width is 1.6384; the right 0.7 must land in the single column.
        let capped = tree(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="10000"><rect x="1.3" width="0.7" height="10000"/></svg>"#,
        );
        let pixmap = rasterize_tree(&capped, 1.0).unwrap();
        assert_eq!((pixmap.width(), pixmap.height()), (1, 8192));
        assert!(pixmap.pixels()[0].alpha() > 0);

        let fractional = tree(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect x="9.5" width="0.5" height="10"/></svg>"#,
        );
        let pixmap = rasterize_tree(&fractional, 1.65).unwrap();
        assert_eq!((pixmap.width(), pixmap.height()), (16, 16));
        assert!(pixmap.pixels()[15].alpha() > 0);
    }

    #[test]
    fn rasterize_tree_renders_an_svg_thinner_than_a_pixel() {
        let thin = tree(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="1" height="20000"><rect width="1" height="20000"/></svg>"#,
        );
        let pixmap = rasterize_tree(&thin, 1.0).unwrap();
        assert_eq!((pixmap.width(), pixmap.height()), (1, 8192));
        assert!(pixmap.pixels()[0].alpha() > 0);
        rasterize_tree(&thin, 0.0).unwrap_err();
    }

    fn text_font(family: &str) -> usvg::Font {
        let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg"><text font-family="{family}">a</text></svg>"#);
        let mut font = None;
        let resolver = SystemFontResolver::new();
        let resolvers = usvg::Resolvers { font: &resolver, ..Default::default() };
        let tree = usvg::Tree::from_str(&svg, &usvg::Options::default(), &resolvers).unwrap();
        for node in tree.root().children() {
            if let usvg::Node::Text(text) = node {
                font = Some(text.chunks()[0].spans()[0].font().clone());
            }
        }
        font.expect("text node keeps its font")
    }

    #[test]
    fn key_matches_system_font_index() {
        let id = SYSTEM_FONTS.ids[3];
        assert_eq!(SystemFontResolver::key(id), Some(FontKey(3)));
    }

    #[test]
    fn select_font_falls_back_for_css_keywords() {
        let resolver = SystemFontResolver::new();
        let key = resolver.select_font(&text_font("system-ui")).expect("a face is selected");
        assert!(resolver.load(key).is_some());
    }

    #[test]
    fn select_fallback_prefers_emoji_font() {
        let resolver = SystemFontResolver::new();
        let font = text_font("Helvetica");
        let base = resolver.select_font(&font).unwrap();
        let key = resolver.select_fallback('😀', &font, &[base]).expect("an emoji face is selected");
        let id = SYSTEM_FONTS.ids[key.0 as usize];
        let family = &SYSTEM_FONTS.db.face(id).unwrap().families[0].0;
        assert!(super::EMOJI_FONT_FAMILIES.contains(&family.as_str()), "{family}");
    }

    #[test]
    fn renders_text_with_system_fonts() {
        let renderer = super::SvgRenderer::new();
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="20"><text y="15" font-family="system-ui">Hi</text></svg>"#;
        let image = renderer.render_parsed(&renderer.parse_svg(svg).unwrap(), 1.).unwrap();
        assert!(image.as_bytes(0).unwrap().as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0));
    }

    #[test]
    fn parsed_size_uses_the_authored_viewport() {
        let renderer = super::SvgRenderer::new();
        let svg = renderer.parse_svg(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 12"/>"#).unwrap();
        assert_eq!(svg.size(), crate::size(crate::px(24.), crate::px(12.)));
    }

    #[test]
    fn render_parsed_scales_the_authored_size_and_smooths() {
        let renderer = super::SvgRenderer::new();
        let svg = renderer.parse_svg(br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="4"/>"#).unwrap();
        let image = renderer.render_parsed(&svg, 3.).unwrap();
        assert_eq!(image.size(0), crate::size(60.into(), 24.into()));
    }

    #[test]
    fn alpha_mask_is_as_wide_as_asked_and_keeps_the_aspect_ratio() {
        let renderer = super::SvgRenderer::new();
        let svg =
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="4"><rect width="10" height="4"/></svg>"#;
        let params = super::RenderSvgParams { path: "a".into(), size: crate::size(20.into(), 20.into()) };
        let (size, mask) = renderer.render_alpha_mask(&params, svg).unwrap();
        assert_eq!(size, crate::size(crate::DevicePixels(20), crate::DevicePixels(8)));
        assert!(mask.iter().all(|alpha| *alpha == 255));
    }

    #[test]
    fn font_has_char_checks_cmap() {
        let mut db = Database::new();
        db.load_system_fonts();
        let id = db
            .query(&Query { families: &[Family::Name("Apple Color Emoji")], ..Query::default() })
            .expect("Apple Color Emoji is installed on macOS");
        assert!(font_has_char(&db, id, '😀'));
        assert!(!font_has_char(&db, id, '\u{e000}'));
    }
}
