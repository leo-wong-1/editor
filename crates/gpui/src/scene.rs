use std::fmt::Debug;
use std::iter::Peekable;
use std::ops::Add;
use std::ops::Range;
use std::ops::Sub;
use std::rc::Rc;
use std::slice;
use std::time::Duration;

use serde::Deserialize;
use serde::Serialize;

use crate::AtlasTextureId;
use crate::AtlasTile;
use crate::Background;
use crate::Bounds;
// lint: expect(module_cycle)
use crate::ContentMask;
use crate::Corners;
use crate::Edges;
use crate::Hsla;
use crate::Pixels;
use crate::Point;
use crate::Radians;
use crate::ScaledPixels;
use crate::Size;
// lint: expect(module_cycle)
use crate::Transformation;
use crate::bounds_tree::BoundsTree;

pub(crate) type DrawOrder = u32;

/// A `u32` boolean (always 0 or 1) so GPU structs have no padding bytes, which would be UB to
/// reinterpret as `&[u8]` when writing instance buffers.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
#[repr(transparent)]
pub(crate) struct PaddedBool32(u32);

impl From<bool> for PaddedBool32 {
    fn from(value: bool) -> Self {
        PaddedBool32(value as u32)
    }
}

#[derive(Default)]
pub struct Scene {
    paint_operations: Vec<PaintOperation>,
    primitive_bounds: BoundsTree<ScaledPixels>,
    layer_stack: Vec<DrawOrder>,
    pub shadows: Vec<Shadow>,
    pub quads: Vec<Quad>,
    pub paths: Vec<Path<ScaledPixels>>,
    pub underlines: Vec<Underline>,
    pub monochrome_sprites: Vec<MonochromeSprite>,
    pub polychrome_sprites: Vec<PolychromeSprite>,
    animations: Vec<SpriteAnimation>,
    pinned: Pinned,
}

/// Clipped primitives a move along an axis could bring into view; a scene stretch with any
/// can't be replayed moved along that axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pinned {
    pub(crate) x: usize,
    pub(crate) y: usize,
}

impl Pinned {
    /// One the mask misses along x stays clipped however far it moves along y, and vice versa;
    /// an empty one is never visible.
    fn clip<T>(&mut self, bounds: &Bounds<T>, mask: &Bounds<T>)
    where
        T: PartialOrd + Add<T, Output = T> + Sub<Output = T> + Clone + Debug + Default + PartialEq,
    {
        if bounds.is_empty() {
            return;
        }
        let overlaps_x = bounds.left() < mask.right() && mask.left() < bounds.right();
        let overlaps_y = bounds.top() < mask.bottom() && mask.top() < bounds.bottom();
        if overlaps_y || !overlaps_x {
            self.x += 1;
        }
        if overlaps_x || !overlaps_y {
            self.y += 1;
        }
    }

    /// Counts a layer at `bounds` that `mask` cuts short: moved along the axis
    /// it is cut on, painting it again would cover a different extent.
    fn cut<T: PartialOrd + Add<T, Output = T> + Clone + Debug + Default + PartialEq>(
        &mut self,
        bounds: &Bounds<T>,
        mask: &Bounds<T>,
    ) {
        if bounds.left() < mask.left() || bounds.right() > mask.right() {
            self.x += 1;
        }
        if bounds.top() < mask.top() || bounds.bottom() > mask.bottom() {
            self.y += 1;
        }
    }
}

impl Scene {
    pub(crate) fn clear(&mut self) {
        self.paint_operations.clear();
        self.primitive_bounds.clear();
        self.layer_stack.clear();
        self.paths.clear();
        self.shadows.clear();
        self.quads.clear();
        self.underlines.clear();
        self.monochrome_sprites.clear();
        self.polychrome_sprites.clear();
        self.animations.clear();
        self.pinned = Pinned::default();
    }

    pub(crate) const fn pinned(&self) -> Pinned {
        self.pinned
    }

    /// Counts a primitive the caller left out because `mask` clips it away.
    pub(crate) fn skip_clipped(&mut self, bounds: &Bounds<Pixels>, mask: &Bounds<Pixels>) {
        self.pinned.clip(bounds, mask);
    }

    /// Counts a layer the caller clipped to `mask`, and whatever it recorded
    /// clipped to the same bounds (the text a line publishes).
    pub(crate) fn cut_layer(&mut self, bounds: &Bounds<Pixels>, mask: &Bounds<Pixels>) {
        self.pinned.cut(bounds, mask);
    }

    /// Inserts a sprite that [`Self::advance_animations`] keeps turning.
    pub(crate) fn insert_animated_sprite(&mut self, mut sprite: MonochromeSprite, animation: SpriteAnimation) {
        sprite.animation = self.animations.len() as u32 + 1;
        let sprite_count = self.monochrome_sprites.len();
        self.insert_primitive(sprite);
        // A sprite that is clipped away isn't inserted.
        if self.monochrome_sprites.len() > sprite_count {
            self.animations.push(animation);
        }
    }

    pub(crate) const fn has_animations(&self) -> bool {
        !self.animations.is_empty()
    }

    /// Moves every animated sprite to its pose at `elapsed` time on the app's
    /// synced animation clock, without the scene being rebuilt.
    pub(crate) fn advance_animations(&mut self, elapsed: Duration) {
        for animation in &self.animations {
            if let Some(sprite) = self.monochrome_sprites.get_mut(animation.sprite_index) {
                sprite.transformation = animation
                    .base
                    // lint: expect(module_cycle)
                    .turned(animation.period, elapsed)
                    // lint: expect(module_cycle)
                    .into_matrix(animation.center, animation.scale_factor);
            }
        }
    }

    pub(crate) const fn len(&self) -> usize {
        self.paint_operations.len()
    }

    pub(crate) fn push_layer(&mut self, bounds: Bounds<ScaledPixels>) {
        let order = self.primitive_bounds.insert(&bounds);
        self.layer_stack.push(order);
        self.paint_operations.push(PaintOperation::StartLayer(bounds));
    }

    pub(crate) fn pop_layer(&mut self) {
        self.layer_stack.pop();
        self.paint_operations.push(PaintOperation::EndLayer);
    }

    pub(crate) fn insert_primitive(&mut self, primitive: impl Into<Primitive>) {
        let mut primitive = primitive.into();
        // lint: expect(module_cycle)
        let clipped_bounds = primitive.bounds().intersect(&primitive.content_mask().bounds);

        if clipped_bounds.is_empty() {
            // lint: expect(module_cycle)
            self.pinned.clip(primitive.bounds(), &primitive.content_mask().bounds);
            return;
        }

        let order = self.layer_stack.last().copied().unwrap_or_else(|| self.primitive_bounds.insert(&clipped_bounds));
        match &mut primitive {
            Primitive::Shadow(shadow) => {
                shadow.order = order;
                self.shadows.push(*shadow);
            }
            Primitive::Quad(quad) => {
                quad.order = order;
                self.quads.push(*quad);
            }
            Primitive::Path(path) => {
                path.order = order;
                path.id = PathId(self.paths.len());
                self.paths.push(path.clone());
            }
            Primitive::Underline(underline) => {
                underline.order = order;
                self.underlines.push(*underline);
            }
            Primitive::MonochromeSprite(sprite) => {
                sprite.order = order;
                self.monochrome_sprites.push(*sprite);
            }
            Primitive::PolychromeSprite(sprite) => {
                sprite.order = order;
                self.polychrome_sprites.push(*sprite);
            }
        }
        self.paint_operations.push(PaintOperation::Primitive(primitive));
    }

    pub(crate) fn replay(&mut self, range: Range<usize>, prev_scene: &Scene) {
        for operation in &prev_scene.paint_operations[range] {
            match operation {
                PaintOperation::Primitive(primitive) => {
                    // Animation ids index the scene they were inserted into.
                    if let Primitive::MonochromeSprite(sprite) = primitive
                        && let Some(animation) = prev_scene.animations.get((sprite.animation as usize).wrapping_sub(1))
                    {
                        self.insert_animated_sprite(*sprite, *animation);
                    } else {
                        self.insert_primitive(primitive.clone());
                    }
                }
                PaintOperation::StartLayer(bounds) => self.push_layer(*bounds),
                PaintOperation::EndLayer => self.pop_layer(),
                PaintOperation::Replayed { recording, offset, .. } => self.replay_moved(recording, *offset),
            }
        }
    }

    /// `None` when an operation from `start` on is an animated sprite, which only its own scene
    /// can replay.
    pub(crate) fn record(&self, start: usize) -> Option<SceneRecording> {
        let mut recording = SceneRecording { moves_with_bounds: true, flat: true, ..SceneRecording::default() };
        let mut bounds: Option<Bounds<ScaledPixels>> = None;
        let mut cover = |covered: Bounds<ScaledPixels>| {
            bounds = Some(bounds.map_or(covered, |bounds| bounds.union(&covered)));
        };
        let mut orders: Option<(DrawOrder, DrawOrder)> = None;
        let mut order = |low: DrawOrder, high: DrawOrder| {
            orders = Some(orders.map_or((low, high), |(min, max)| (min.min(low), max.max(high))));
        };
        for operation in &self.paint_operations[start..] {
            match operation {
                PaintOperation::Primitive(primitive) => {
                    // lint: expect(module_cycle)
                    cover(primitive.bounds().intersect(&primitive.content_mask().bounds));
                    match primitive {
                        Primitive::Shadow(shadow) => recording.shadows.push(*shadow),
                        Primitive::Quad(quad) => recording.quads.push(*quad),
                        Primitive::Path(path) => {
                            recording.moves_with_bounds = false;
                            recording.paths.push(path.clone());
                        }
                        Primitive::Underline(underline) => recording.underlines.push(*underline),
                        Primitive::MonochromeSprite(sprite) => {
                            if sprite.animation != 0 {
                                return None;
                            }
                            recording.moves_with_bounds &= sprite.transformation == TransformationMatrix::unit();
                            recording.monochrome_sprites.push(*sprite);
                        }
                        Primitive::PolychromeSprite(sprite) => recording.polychrome_sprites.push(*sprite),
                    }
                    order(primitive.order(), primitive.order());
                }
                PaintOperation::StartLayer(layer_bounds) => {
                    recording.flat = false;
                    cover(*layer_bounds);
                }
                PaintOperation::EndLayer => {}
                PaintOperation::Replayed { recording: nested, offset, order: nested_order } => {
                    cover(nested.bounds + *offset);
                    order(*nested_order, *nested_order + (nested.max_order - nested.min_order));
                    recording.moves_with_bounds &= nested.moves_with_bounds;
                    recording.flat &= nested.flat;
                    let shift = nested_order.wrapping_sub(nested.min_order);
                    let skipped = &mut Pinned::default();
                    append_moved(&mut recording.shadows, &nested.shadows, *offset, shift, skipped);
                    append_moved(&mut recording.quads, &nested.quads, *offset, shift, skipped);
                    append_moved(&mut recording.paths, &nested.paths, *offset, shift, skipped);
                    append_moved(&mut recording.underlines, &nested.underlines, *offset, shift, skipped);
                    append_moved(
                        &mut recording.monochrome_sprites,
                        &nested.monochrome_sprites,
                        *offset,
                        shift,
                        skipped,
                    );
                    append_moved(
                        &mut recording.polychrome_sprites,
                        &nested.polychrome_sprites,
                        *offset,
                        shift,
                        skipped,
                    );
                }
            }
        }
        recording.bounds = bounds.unwrap_or_default();
        (recording.min_order, recording.max_order) = orders.unwrap_or_default();
        Some(recording)
    }

    /// Adds `recording` again as one batch in the draw order, moved by `offset`; the content masks stay.
    /// Only `PaintRecording::replay_offset` decides whether a recording may move.
    pub(crate) fn replay_moved(&mut self, recording: &Rc<SceneRecording>, offset: Point<ScaledPixels>) {
        if recording.is_empty() {
            return;
        }
        // Like primitives painted there, a recording without layers of its own joins the open layer.
        let order = match self.layer_stack.last() {
            Some(layer) if recording.flat && recording.min_order == recording.max_order => *layer,
            _ => self
                .primitive_bounds
                .insert_span(&(recording.bounds + offset), recording.max_order - recording.min_order),
        };
        let shift = order.wrapping_sub(recording.min_order);
        let pinned = &mut self.pinned;
        let paths_start = self.paths.len();
        append_moved(&mut self.shadows, &recording.shadows, offset, shift, pinned);
        append_moved(&mut self.quads, &recording.quads, offset, shift, pinned);
        append_moved(&mut self.paths, &recording.paths, offset, shift, pinned);
        append_moved(&mut self.underlines, &recording.underlines, offset, shift, pinned);
        append_moved(&mut self.monochrome_sprites, &recording.monochrome_sprites, offset, shift, pinned);
        append_moved(&mut self.polychrome_sprites, &recording.polychrome_sprites, offset, shift, pinned);
        for (index, path) in self.paths.iter_mut().enumerate().skip(paths_start) {
            path.id = PathId(index);
        }
        self.paint_operations.push(PaintOperation::Replayed { recording: Rc::clone(recording), offset, order });
    }

    pub(crate) fn finish(&mut self) {
        let keys = &mut Vec::new();
        sort_in_place(&mut self.shadows, keys, |shadow| (shadow.order, 0));
        sort_in_place(&mut self.quads, keys, |quad| (quad.order, 0));
        // Paths aren't `Copy` and there are few of them.
        self.paths.sort_by_key(|path| path.order);
        sort_in_place(&mut self.underlines, keys, |underline| (underline.order, 0));
        sort_in_place(&mut self.monochrome_sprites, keys, |sprite| (sprite.order, sprite.tile.texture_id.index));
        sort_in_place(&mut self.polychrome_sprites, keys, |sprite| (sprite.order, sprite.tile.texture_id.index));

        // Sorting moved the sprites, so animations learn where theirs ended up.
        if !self.animations.is_empty() {
            for (index, sprite) in self.monochrome_sprites.iter().enumerate() {
                if let Some(animation) = self.animations.get_mut((sprite.animation as usize).wrapping_sub(1)) {
                    animation.sprite_index = index;
                }
            }
        }
    }

    pub fn batches(&self) -> impl Iterator<Item = PrimitiveBatch> + '_ {
        BatchIterator {
            shadows_start: 0,
            shadows_iter: self.shadows.iter().peekable(),
            quads_start: 0,
            quads_iter: self.quads.iter().peekable(),
            paths_start: 0,
            paths_iter: self.paths.iter().peekable(),
            underlines_start: 0,
            underlines_iter: self.underlines.iter().peekable(),
            monochrome_sprites_start: 0,
            monochrome_sprites_iter: self.monochrome_sprites.iter().peekable(),
            polychrome_sprites_start: 0,
            polychrome_sprites_iter: self.polychrome_sprites.iter().peekable(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Default)]

enum PrimitiveKind {
    Shadow,
    #[default]
    Quad,
    Path,
    Underline,
    MonochromeSprite,
    PolychromeSprite,
}

#[derive(Clone)]
enum PaintOperation {
    Primitive(Primitive),
    StartLayer(Bounds<ScaledPixels>),
    EndLayer,
    /// A recording added by [`Scene::replay_moved`], whose lowest order became `order`.
    Replayed {
        recording: Rc<SceneRecording>,
        offset: Point<ScaledPixels>,
        order: DrawOrder,
    },
}

/// The primitives of a stretch of a scene, kept by kind to be added to later scenes in bulk.
#[derive(Default)]
pub(crate) struct SceneRecording {
    shadows: Vec<Shadow>,
    quads: Vec<Quad>,
    paths: Vec<Path<ScaledPixels>>,
    underlines: Vec<Underline>,
    monochrome_sprites: Vec<MonochromeSprite>,
    polychrome_sprites: Vec<PolychromeSprite>,
    /// Covers every primitive and layer recorded.
    bounds: Bounds<ScaledPixels>,
    /// The orders the primitives had in the scene they were recorded from.
    min_order: DrawOrder,
    max_order: DrawOrder,
    /// Whether nothing recorded was in a layer of its own.
    flat: bool,
    /// Whether moving every primitive's bounds moves the primitive: false with
    /// a path or a transformed sprite.
    pub(crate) moves_with_bounds: bool,
}

impl SceneRecording {
    const fn is_empty(&self) -> bool {
        self.shadows.is_empty()
            && self.quads.is_empty()
            && self.paths.is_empty()
            && self.underlines.is_empty()
            && self.monochrome_sprites.is_empty()
            && self.polychrome_sprites.is_empty()
    }
}

/// What [`append_moved`] reads and writes of a primitive, whatever its kind.
trait Placed {
    // lint: expect(module_cycle)
    fn placement(&mut self) -> (&mut DrawOrder, &mut Bounds<ScaledPixels>, &ContentMask<ScaledPixels>);
}

macro_rules! impl_placed {
    ($($kind:ty),*) => {$(
        impl Placed for $kind {
            #[inline]
            fn placement(&mut self) -> (&mut DrawOrder, &mut Bounds<ScaledPixels>, &ContentMask<ScaledPixels>) {
                (&mut self.order, &mut self.bounds, &self.content_mask)
            }
        }
    )*};
}

// lint: expect(module_cycle)
impl_placed!(Shadow, Quad, Path<ScaledPixels>, Underline, MonochromeSprite, PolychromeSprite);

/// Appends `source` moved by `offset` with `order_shift` added to each order (wrapping, so it can lower
/// them), leaving out what the move puts outside its content mask.
#[inline]
fn append_moved<T: Placed + Clone>(
    target: &mut Vec<T>,
    source: &[T],
    offset: Point<ScaledPixels>,
    order_shift: DrawOrder,
    pinned: &mut Pinned,
) {
    target.reserve(source.len());
    for primitive in source {
        let mut primitive = primitive.clone();
        let (order, bounds, content_mask) = primitive.placement();
        *bounds = *bounds + offset;
        // lint: expect(module_cycle)
        if bounds.intersect(&content_mask.bounds).is_empty() {
            // lint: expect(module_cycle)
            pinned.clip(bounds, &content_mask.bounds);
            continue;
        }
        *order = order.wrapping_add(order_shift);
        target.push(primitive);
    }
}

#[derive(Clone)]
pub(crate) enum Primitive {
    Shadow(Shadow),
    Quad(Quad),
    Path(Path<ScaledPixels>),
    Underline(Underline),
    MonochromeSprite(MonochromeSprite),
    PolychromeSprite(PolychromeSprite),
}

impl Primitive {
    const fn bounds(&self) -> &Bounds<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.bounds,
            Primitive::Quad(quad) => &quad.bounds,
            Primitive::Path(path) => &path.bounds,
            Primitive::Underline(underline) => &underline.bounds,
            Primitive::MonochromeSprite(sprite) => &sprite.bounds,
            Primitive::PolychromeSprite(sprite) => &sprite.bounds,
        }
    }

    const fn order(&self) -> DrawOrder {
        match self {
            Primitive::Shadow(shadow) => shadow.order,
            Primitive::Quad(quad) => quad.order,
            Primitive::Path(path) => path.order,
            Primitive::Underline(underline) => underline.order,
            Primitive::MonochromeSprite(sprite) => sprite.order,
            Primitive::PolychromeSprite(sprite) => sprite.order,
        }
    }

    // lint: expect(module_cycle)
    const fn content_mask(&self) -> &ContentMask<ScaledPixels> {
        match self {
            Primitive::Shadow(shadow) => &shadow.content_mask,
            Primitive::Quad(quad) => &quad.content_mask,
            Primitive::Path(path) => &path.content_mask,
            Primitive::Underline(underline) => &underline.content_mask,
            Primitive::MonochromeSprite(sprite) => &sprite.content_mask,
            Primitive::PolychromeSprite(sprite) => &sprite.content_mask,
        }
    }
}

struct BatchIterator<'a> {
    shadows_start: usize,
    shadows_iter: Peekable<slice::Iter<'a, Shadow>>,
    quads_start: usize,
    quads_iter: Peekable<slice::Iter<'a, Quad>>,
    paths_start: usize,
    paths_iter: Peekable<slice::Iter<'a, Path<ScaledPixels>>>,
    underlines_start: usize,
    underlines_iter: Peekable<slice::Iter<'a, Underline>>,
    monochrome_sprites_start: usize,
    monochrome_sprites_iter: Peekable<slice::Iter<'a, MonochromeSprite>>,
    polychrome_sprites_start: usize,
    polychrome_sprites_iter: Peekable<slice::Iter<'a, PolychromeSprite>>,
}

impl Iterator for BatchIterator<'_> {
    type Item = PrimitiveBatch;

    fn next(&mut self) -> Option<Self::Item> {
        let mut orders_and_kinds = [
            (self.shadows_iter.peek().map(|s| s.order), PrimitiveKind::Shadow),
            (self.quads_iter.peek().map(|q| q.order), PrimitiveKind::Quad),
            (self.paths_iter.peek().map(|q| q.order), PrimitiveKind::Path),
            (self.underlines_iter.peek().map(|u| u.order), PrimitiveKind::Underline),
            (self.monochrome_sprites_iter.peek().map(|s| s.order), PrimitiveKind::MonochromeSprite),
            (self.polychrome_sprites_iter.peek().map(|s| s.order), PrimitiveKind::PolychromeSprite),
        ];
        orders_and_kinds.sort_by_key(|(order, kind)| (order.unwrap_or(u32::MAX), *kind));

        let first = orders_and_kinds[0];
        let second = orders_and_kinds[1];
        let (batch_kind, max_order_and_kind) = if first.0.is_some() {
            (first.1, (second.0.unwrap_or(u32::MAX), second.1))
        } else {
            return None;
        };

        match batch_kind {
            PrimitiveKind::Shadow => {
                let shadows_start = self.shadows_start;
                let mut shadows_end = shadows_start + 1;
                self.shadows_iter.next();
                while self.shadows_iter.next_if(|shadow| (shadow.order, batch_kind) < max_order_and_kind).is_some() {
                    shadows_end += 1;
                }
                self.shadows_start = shadows_end;
                Some(PrimitiveBatch::Shadows(shadows_start..shadows_end))
            }
            PrimitiveKind::Quad => {
                let quads_start = self.quads_start;
                let mut quads_end = quads_start + 1;
                self.quads_iter.next();
                while self.quads_iter.next_if(|quad| (quad.order, batch_kind) < max_order_and_kind).is_some() {
                    quads_end += 1;
                }
                self.quads_start = quads_end;
                Some(PrimitiveBatch::Quads(quads_start..quads_end))
            }
            PrimitiveKind::Path => {
                let paths_start = self.paths_start;
                let mut paths_end = paths_start + 1;
                self.paths_iter.next();
                while self.paths_iter.next_if(|path| (path.order, batch_kind) < max_order_and_kind).is_some() {
                    paths_end += 1;
                }
                self.paths_start = paths_end;
                Some(PrimitiveBatch::Paths(paths_start..paths_end))
            }
            PrimitiveKind::Underline => {
                let underlines_start = self.underlines_start;
                let mut underlines_end = underlines_start + 1;
                self.underlines_iter.next();
                while self
                    .underlines_iter
                    .next_if(|underline| (underline.order, batch_kind) < max_order_and_kind)
                    .is_some()
                {
                    underlines_end += 1;
                }
                self.underlines_start = underlines_end;
                Some(PrimitiveBatch::Underlines(underlines_start..underlines_end))
            }
            PrimitiveKind::MonochromeSprite => {
                let texture_id =
                    self.monochrome_sprites_iter.peek().expect("batch kind came from a peeked sprite").tile.texture_id;
                let sprites_start = self.monochrome_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.monochrome_sprites_iter.next();
                while self
                    .monochrome_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.monochrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::MonochromeSprites { texture_id, range: sprites_start..sprites_end })
            }
            PrimitiveKind::PolychromeSprite => {
                let texture_id =
                    self.polychrome_sprites_iter.peek().expect("batch kind came from a peeked sprite").tile.texture_id;
                let sprites_start = self.polychrome_sprites_start;
                let mut sprites_end = sprites_start + 1;
                self.polychrome_sprites_iter.next();
                while self
                    .polychrome_sprites_iter
                    .next_if(|sprite| {
                        (sprite.order, batch_kind) < max_order_and_kind && sprite.tile.texture_id == texture_id
                    })
                    .is_some()
                {
                    sprites_end += 1;
                }
                self.polychrome_sprites_start = sprites_end;
                Some(PrimitiveBatch::PolychromeSprites { texture_id, range: sprites_start..sprites_end })
            }
        }
    }
}

#[derive(Debug)]
pub enum PrimitiveBatch {
    Shadows(Range<usize>),
    Quads(Range<usize>),
    Paths(Range<usize>),
    Underlines(Range<usize>),
    MonochromeSprites { texture_id: AtlasTextureId, range: Range<usize> },
    PolychromeSprites { texture_id: AtlasTextureId, range: Range<usize> },
}

#[derive(Default, Debug, Copy, Clone)]
#[repr(C)]
pub struct Quad {
    pub(crate) order: DrawOrder,
    pub(crate) border_style: BorderStyle,
    pub(crate) bounds: Bounds<ScaledPixels>,
    // lint: expect(module_cycle)
    pub(crate) content_mask: ContentMask<ScaledPixels>,
    pub(crate) background: Background,
    pub(crate) border_color: Hsla,
    pub(crate) corner_radii: Corners<ScaledPixels>,
    pub(crate) border_widths: Edges<ScaledPixels>,
}

impl From<Quad> for Primitive {
    fn from(quad: Quad) -> Self {
        Primitive::Quad(quad)
    }
}

#[derive(Debug, Copy, Clone)]
#[repr(C)]
pub struct Underline {
    pub(crate) order: DrawOrder,
    pub(crate) pad: u32, // align to 8 bytes
    pub(crate) bounds: Bounds<ScaledPixels>,
    // lint: expect(module_cycle)
    pub(crate) content_mask: ContentMask<ScaledPixels>,
    pub(crate) color: Hsla,
    pub(crate) thickness: ScaledPixels,
    pub(crate) wavy: PaddedBool32,
}

impl From<Underline> for Primitive {
    fn from(underline: Underline) -> Self {
        Primitive::Underline(underline)
    }
}

#[derive(Debug, Copy, Clone)]
#[repr(C)]
pub struct Shadow {
    pub(crate) order: DrawOrder,
    pub(crate) blur_radius: ScaledPixels,
    pub(crate) bounds: Bounds<ScaledPixels>,
    pub(crate) corner_radii: Corners<ScaledPixels>,
    // lint: expect(module_cycle)
    pub(crate) content_mask: ContentMask<ScaledPixels>,
    pub(crate) color: Hsla,
    pub(crate) element_bounds: Bounds<ScaledPixels>,
    pub(crate) element_corner_radii: Corners<ScaledPixels>,
    /// 0 = drop shadow (rendered outside the element), 1 = inset shadow (rendered inside).
    pub(crate) inset: u32,
    pub(crate) pad: u32, // align to 8 bytes
}

impl From<Shadow> for Primitive {
    fn from(shadow: Shadow) -> Self {
        Primitive::Shadow(shadow)
    }
}

/// The style of a border.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(C)]
pub enum BorderStyle {
    /// A solid border.
    #[default]
    Solid = 0,
    /// A dashed border.
    Dashed = 1,
}

/// A data type representing a 2 dimensional transformation that can be applied to an element.
#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub(crate) struct TransformationMatrix {
    /// 2x2 matrix containing rotation and scale,
    /// stored row-major.
    rotation_scale: [[f32; 2]; 2],
    /// translation vector.
    translation: [f32; 2],
}

impl Eq for TransformationMatrix {}

impl TransformationMatrix {
    /// The unit matrix, has no effect.
    pub(crate) const fn unit() -> Self {
        Self { rotation_scale: [[1.0, 0.0], [0.0, 1.0]], translation: [0.0, 0.0] }
    }

    /// Move the origin by a given point.
    pub(crate) fn translate(self, point: Point<ScaledPixels>) -> Self {
        self.compose(Self { rotation_scale: [[1.0, 0.0], [0.0, 1.0]], translation: [point.x.0, point.y.0] })
    }

    /// Clockwise rotation in radians around the origin.
    pub(crate) fn rotate(self, angle: Radians) -> Self {
        self.compose(Self {
            rotation_scale: [[angle.0.cos(), -angle.0.sin()], [angle.0.sin(), angle.0.cos()]],
            translation: [0.0, 0.0],
        })
    }

    /// Scale around the origin.
    pub(crate) fn scale(self, size: Size<f32>) -> Self {
        self.compose(Self { rotation_scale: [[size.width, 0.0], [0.0, size.height]], translation: [0.0, 0.0] })
    }

    /// Applies `other` first, then `self`.
    #[inline]
    fn compose(self, other: TransformationMatrix) -> TransformationMatrix {
        if other == Self::unit() {
            return self;
        }
        // Perform matrix multiplication
        TransformationMatrix {
            rotation_scale: [
                [
                    self.rotation_scale[0][0] * other.rotation_scale[0][0]
                        + self.rotation_scale[0][1] * other.rotation_scale[1][0],
                    self.rotation_scale[0][0] * other.rotation_scale[0][1]
                        + self.rotation_scale[0][1] * other.rotation_scale[1][1],
                ],
                [
                    self.rotation_scale[1][0] * other.rotation_scale[0][0]
                        + self.rotation_scale[1][1] * other.rotation_scale[1][0],
                    self.rotation_scale[1][0] * other.rotation_scale[0][1]
                        + self.rotation_scale[1][1] * other.rotation_scale[1][1],
                ],
            ],
            translation: [
                self.translation[0]
                    + self.rotation_scale[0][0] * other.translation[0]
                    + self.rotation_scale[0][1] * other.translation[1],
                self.translation[1]
                    + self.rotation_scale[1][0] * other.translation[0]
                    + self.rotation_scale[1][1] * other.translation[1],
            ],
        }
    }
}

impl Default for TransformationMatrix {
    fn default() -> Self {
        Self::unit()
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct MonochromeSprite {
    pub(crate) order: DrawOrder,
    /// One more than the index of the sprite's [`SpriteAnimation`] in its scene, or 0 for none.
    /// It sits in the instance's alignment padding; renderers ignore it.
    pub(crate) animation: u32,
    pub(crate) tile: AtlasTile,
    pub(crate) bounds: Bounds<ScaledPixels>,
    // lint: expect(module_cycle)
    pub(crate) content_mask: ContentMask<ScaledPixels>,
    pub(crate) color: Hsla,
    pub(crate) transformation: TransformationMatrix,
}

/// A continuous rotation the window applies to a sprite right before every
/// present, so the scene can be presented again without being redrawn.
#[derive(Copy, Clone, Debug)]
pub(crate) struct SpriteAnimation {
    // lint: expect(module_cycle)
    base: Transformation,
    period: Duration,
    center: Point<Pixels>,
    scale_factor: f32,
    sprite_index: usize,
}

impl SpriteAnimation {
    /// `period` must not be zero.
    // lint: expect(module_cycle)
    pub(crate) const fn new(base: Transformation, period: Duration, center: Point<Pixels>, scale_factor: f32) -> Self {
        Self { base, period, center, scale_factor, sprite_index: usize::MAX }
    }
}

impl From<MonochromeSprite> for Primitive {
    fn from(sprite: MonochromeSprite) -> Self {
        Primitive::MonochromeSprite(sprite)
    }
}

#[derive(Copy, Clone, Debug)]
#[repr(C)]
pub struct PolychromeSprite {
    pub(crate) order: DrawOrder,
    pub(crate) tile: AtlasTile,
    pub(crate) opacity: f32,
    pub(crate) bounds: Bounds<ScaledPixels>,
    // lint: expect(module_cycle)
    pub(crate) content_mask: ContentMask<ScaledPixels>,
    pub(crate) corner_radii: Corners<ScaledPixels>,
}

impl From<PolychromeSprite> for Primitive {
    fn from(sprite: PolychromeSprite) -> Self {
        Primitive::PolychromeSprite(sprite)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
struct PathId(usize);

/// A line made up of a series of vertices and control points.
#[derive(Clone, Debug)]
pub struct Path<P: Clone + Debug + Default + PartialEq> {
    id: PathId,
    pub order: DrawOrder,
    pub bounds: Bounds<P>,
    // lint: expect(module_cycle)
    pub content_mask: ContentMask<P>,
    pub vertices: Vec<PathVertex<P>>,
    pub color: Background,
    start: Point<P>,
    current: Point<P>,
    contour_count: usize,
}

impl Path<Pixels> {
    /// Create a new path with the given starting point.
    pub(crate) fn new(start: Point<Pixels>) -> Self {
        Self {
            id: PathId(0),
            order: DrawOrder::default(),
            vertices: Vec::new(),
            start,
            current: start,
            bounds: Bounds { origin: start, size: Size::default() },
            // lint: expect(module_cycle)
            content_mask: ContentMask::default(),
            color: Background::default(),
            contour_count: 0,
        }
    }

    /// Scale this path by the given factor.
    pub(crate) fn scale(&self, factor: f32) -> Path<ScaledPixels> {
        Path {
            id: self.id,
            order: self.order,
            bounds: self.bounds.scale(factor),
            // lint: expect(module_cycle)
            content_mask: self.content_mask.scale(factor),
            vertices: self.vertices.iter().map(|vertex| vertex.scale(factor)).collect(),
            start: self.start.map(|start| start.scale(factor)),
            current: self.current.scale(factor),
            contour_count: self.contour_count,
            color: self.color,
        }
    }

    /// Push a triangle to the Path.
    pub(crate) fn push_triangle(
        &mut self,
        xy: (Point<Pixels>, Point<Pixels>, Point<Pixels>),
        st: (Point<f32>, Point<f32>, Point<f32>),
    ) {
        self.bounds = self
            .bounds
            .union(&Bounds { origin: xy.0, size: Size::default() })
            .union(&Bounds { origin: xy.1, size: Size::default() })
            .union(&Bounds { origin: xy.2, size: Size::default() });

        // lint: expect(module_cycle)
        self.vertices.push(PathVertex { xy_position: xy.0, st_position: st.0, content_mask: ContentMask::default() });
        // lint: expect(module_cycle)
        self.vertices.push(PathVertex { xy_position: xy.1, st_position: st.1, content_mask: ContentMask::default() });
        // lint: expect(module_cycle)
        self.vertices.push(PathVertex { xy_position: xy.2, st_position: st.2, content_mask: ContentMask::default() });
    }
}

impl<T> Path<T>
where
    T: Clone + Debug + Default + PartialEq + PartialOrd + Add<T, Output = T> + Sub<Output = T>,
{
    pub fn clipped_bounds(&self) -> Bounds<T> {
        // lint: expect(module_cycle)
        self.bounds.intersect(&self.content_mask.bounds)
    }
}

impl From<Path<ScaledPixels>> for Primitive {
    fn from(path: Path<ScaledPixels>) -> Self {
        Primitive::Path(path)
    }
}

#[derive(Clone, Debug)]
#[repr(C)]
pub struct PathVertex<P: Clone + Debug + Default + PartialEq> {
    pub xy_position: Point<P>,
    pub st_position: Point<f32>,
    // lint: expect(module_cycle)
    content_mask: ContentMask<P>,
}

impl PathVertex<Pixels> {
    fn scale(&self, factor: f32) -> PathVertex<ScaledPixels> {
        PathVertex {
            xy_position: self.xy_position.scale(factor),
            st_position: self.st_position,
            // lint: expect(module_cycle)
            content_mask: self.content_mask.scale(factor),
        }
    }
}

/// Sorts small `(key, index)` pairs then moves each primitive once, since shuffling large
/// primitives directly is copy-bound. The index keeps ties in insertion order.
fn sort_in_place<T: Copy>(primitives: &mut [T], keys: &mut Vec<(u64, u32)>, key: impl Fn(&T) -> (u32, u32)) {
    if primitives.is_sorted_by_key(&key) {
        return;
    }
    keys.clear();
    keys.extend(primitives.iter().enumerate().map(|(index, primitive)| {
        let (major, minor) = key(primitive);
        ((u64::from(major) << 32) | u64::from(minor), index as u32)
    }));
    keys.sort_unstable();

    // `keys[target].1` is the source index for `target`. Follow each cycle of that
    // permutation, marking visited slots by pointing them at themselves.
    for start in 0..primitives.len() {
        if keys[start].1 as usize == start {
            continue;
        }
        let displaced = primitives[start];
        let mut target = start;
        loop {
            let source = keys[target].1 as usize;
            keys[target].1 = target as u32;
            if source == start {
                primitives[target] = displaced;
                break;
            }
            primitives[target] = primitives[source];
            target = source;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::time::Duration;

    use super::MonochromeSprite;
    use super::Pinned;
    use super::Scene;
    use super::SpriteAnimation;
    use super::TransformationMatrix;
    use super::sort_in_place;
    use crate::AtlasTextureId;
    use crate::AtlasTextureKind;
    use crate::AtlasTile;
    use crate::Bounds;
    use crate::ContentMask;
    use crate::DevicePixels;
    use crate::Hsla;
    use crate::ScaledPixels;
    use crate::TileId;
    use crate::Transformation;
    use crate::point;
    use crate::px;
    use crate::size;

    fn sprite(x: f32, visible: bool) -> MonochromeSprite {
        let bounds = Bounds {
            origin: point(ScaledPixels(x), ScaledPixels(0.)),
            size: size(ScaledPixels(16.), ScaledPixels(16.)),
        };
        MonochromeSprite {
            order: 0,
            animation: 0,
            tile: AtlasTile {
                texture_id: AtlasTextureId { index: 0, kind: AtlasTextureKind::Monochrome },
                tile_id: TileId(0),
                padding: 0,
                bounds: Bounds::<DevicePixels>::default(),
            },
            bounds,
            content_mask: ContentMask { bounds: if visible { bounds } else { Bounds::default() } },
            color: Hsla::default(),
            transformation: TransformationMatrix::unit(),
        }
    }

    fn spin() -> SpriteAnimation {
        SpriteAnimation::new(Transformation::default(), Duration::from_secs(2), point(px(0.), px(0.)), 1.)
    }

    fn animated_sprite_xs(scene: &Scene) -> Vec<f32> {
        scene
            .monochrome_sprites
            .iter()
            .filter(|sprite| sprite.animation != 0)
            .map(|sprite| sprite.bounds.origin.x.0)
            .collect()
    }

    #[test]
    fn replay_moved_moves_primitives_and_layers() {
        let mut scene = Scene::default();
        scene.insert_primitive(sprite(80., true));
        scene.push_layer(sprite(0., true).bounds);
        scene.insert_primitive(sprite(0., true));
        scene.pop_layer();
        scene.insert_primitive(sprite(40., true));
        let recording = Rc::new(scene.record(1).unwrap());
        assert!(recording.moves_with_bounds);

        let mut next = Scene::default();
        next.replay_moved(&recording, point(ScaledPixels(0.), ScaledPixels(12.)));
        assert_eq!(next.len(), 1, "a replay is one operation");
        let moved: Vec<(f32, f32)> =
            next.monochrome_sprites.iter().map(|sprite| (sprite.bounds.origin.x.0, sprite.bounds.origin.y.0)).collect();
        assert_eq!(moved, [(0., 12.), (40., 12.)]);
        assert_eq!(next.pinned(), Pinned::default());

        // The content mask stays: a primitive moved out of it is dropped, and
        // comes back when the recording is replayed inside it again.
        let mut far = Scene::default();
        far.replay_moved(&recording, point(ScaledPixels(0.), ScaledPixels(16.)));
        assert!(far.monochrome_sprites.is_empty());
        assert_eq!(far.pinned(), Pinned { x: 0, y: 2 });
        far.replay_moved(&recording, point(ScaledPixels(0.), ScaledPixels(0.)));
        assert_eq!(far.monochrome_sprites.len(), 2);
    }

    /// A sprite whose mask lets it move along x.
    fn unclipped(x: f32) -> MonochromeSprite {
        let mut sprite = sprite(x, true);
        sprite.content_mask.bounds.origin.x = ScaledPixels(-4000.);
        sprite.content_mask.bounds.size.width = ScaledPixels(8000.);
        sprite
    }

    fn orders(scene: &Scene) -> Vec<(f32, u32)> {
        scene.monochrome_sprites.iter().map(|sprite| (sprite.bounds.origin.x.0, sprite.order)).collect()
    }

    #[test]
    fn replayed_recording_is_one_batch_in_the_draw_order() {
        let mut scene = Scene::default();
        scene.insert_primitive(unclipped(100.));
        scene.insert_primitive(unclipped(108.));
        scene.insert_primitive(unclipped(140.));
        assert_eq!(orders(&scene), [(100., 1), (108., 2), (140., 1)]);
        let recording = Rc::new(scene.record(0).unwrap());

        // Above what its bounds overlap, in the order it was painted in, and below what comes later.
        let mut next = Scene::default();
        next.insert_primitive(sprite(4., true));
        next.insert_primitive(sprite(8., true));
        next.replay_moved(&recording, point(ScaledPixels(-100.), ScaledPixels(0.)));
        next.insert_primitive(unclipped(44.));
        next.insert_primitive(unclipped(300.));
        assert_eq!(orders(&next), [(4., 1), (8., 2), (0., 3), (8., 4), (40., 3), (44., 5), (300., 1)]);

        // A cached view replays the operation, and a recording around it takes its primitives in.
        let mut replayed = Scene::default();
        replayed.replay(0..next.len(), &next);
        assert_eq!(orders(&replayed), orders(&next));
        let outer = Rc::new(next.record(2).unwrap());
        assert!(outer.moves_with_bounds);
        let mut moved = Scene::default();
        moved.replay_moved(&outer, point(ScaledPixels(1000.), ScaledPixels(0.)));
        assert_eq!(orders(&moved), [(1000., 3), (1008., 4), (1040., 3), (1044., 5), (1300., 1)]);
    }

    #[test]
    fn empty_recording_takes_no_place() {
        let mut scene = Scene::default();
        scene.push_layer(Bounds {
            origin: point(ScaledPixels(0.), ScaledPixels(0.)),
            size: size(ScaledPixels(10.), ScaledPixels(10.)),
        });
        scene.pop_layer();
        let empty = Rc::new(scene.record(0).unwrap());

        let mut next = Scene::default();
        next.replay_moved(&empty, point(ScaledPixels(500.), ScaledPixels(0.)));
        assert_eq!(next.len(), 0);
        next.insert_primitive(unclipped(0.));
        let outer = Rc::new(next.record(0).unwrap());
        assert_eq!(outer.bounds, next.monochrome_sprites[0].bounds);
    }

    #[test]
    fn replayed_recording_without_layers_joins_the_open_layer() {
        let layer = Bounds {
            origin: point(ScaledPixels(0.), ScaledPixels(0.)),
            size: size(ScaledPixels(400.), ScaledPixels(16.)),
        };
        let mut scene = Scene::default();
        scene.push_layer(layer);
        scene.insert_primitive(unclipped(0.));
        scene.insert_primitive(unclipped(8.));
        let flat = Rc::new(scene.record(1).unwrap());
        scene.pop_layer();
        let layered = Rc::new(scene.record(0).unwrap());

        let mut next = Scene::default();
        next.insert_primitive(sprite(0., true));
        next.push_layer(layer);
        next.replay_moved(&flat, point(ScaledPixels(0.), ScaledPixels(0.)));
        next.replay_moved(&layered, point(ScaledPixels(100.), ScaledPixels(0.)));
        next.pop_layer();
        assert_eq!(orders(&next), [(0., 1), (0., 2), (8., 2), (100., 3), (108., 3)]);
    }

    #[test]
    fn record_refuses_animations_and_marks_what_does_not_move() {
        let mut scene = Scene::default();
        scene.insert_primitive(sprite(0., true));
        let mut turned = sprite(8., true);
        turned.transformation = TransformationMatrix::unit().rotate(crate::Radians(1.));
        scene.insert_primitive(turned);
        assert!(scene.record(0).is_some_and(|recording| !recording.moves_with_bounds));
        scene.insert_animated_sprite(sprite(4., true), spin());
        assert!(scene.record(0).is_none());
        assert!(scene.record(scene.len()).is_some_and(|recording| recording.moves_with_bounds));
    }

    #[test]
    fn clipped_primitives_pin_the_axis_that_could_reveal_them() {
        let mask = Bounds { origin: point(px(0.), px(0.)), size: size(px(100.), px(100.)) };
        let pinned = |x: f32, y: f32, width: f32| {
            let mut pinned = Pinned::default();
            pinned.clip(&Bounds { origin: point(px(x), px(y)), size: size(px(width), px(10.)) }, &mask);
            (pinned.x, pinned.y)
        };
        // Past the right edge: scrolling vertically never shows it.
        assert_eq!(pinned(120., 40., 10.), (1, 0));
        // Above the top edge: scrolling vertically can.
        assert_eq!(pinned(40., -20., 10.), (0, 1));
        assert_eq!(pinned(120., -20., 10.), (1, 1));
        assert_eq!(pinned(40., -20., 0.), (0, 0), "empty");

        let cut = |x: f32, y: f32| {
            let mut pinned = Pinned::default();
            pinned.cut(&Bounds { origin: point(px(x), px(y)), size: size(px(50.), px(20.)) }, &mask);
            (pinned.x, pinned.y)
        };
        assert_eq!(cut(10., 40.), (0, 0));
        // A long line running past the right edge still scrolls vertically.
        assert_eq!(cut(80., 40.), (1, 0));
        // A row half above the top edge, or half below the bottom one, doesn't.
        assert_eq!(cut(10., -8.), (0, 1));
        assert_eq!(cut(10., 92.), (0, 1));
        assert_eq!(cut(-10., 120.), (1, 1));

        let mut scene = Scene::default();
        let mut right = sprite(200., true);
        right.content_mask = ContentMask { bounds: sprite(0., true).bounds };
        scene.insert_primitive(right);
        assert_eq!(scene.pinned(), Pinned { x: 1, y: 0 });
    }

    #[test]
    fn animated_sprites_turn_in_place_and_survive_replay() {
        let mut scene = Scene::default();
        // Overlapping sprites get increasing orders, so sorting keeps this order.
        scene.insert_primitive(sprite(0., true));
        scene.insert_animated_sprite(sprite(100., false), spin());
        scene.insert_animated_sprite(sprite(4., true), spin());
        scene.insert_primitive(sprite(8., true));
        assert!(scene.has_animations());
        assert_eq!(animated_sprite_xs(&scene), [4.], "a clipped sprite takes no animation");

        // A cached view's primitives are replayed into the next scene, where
        // animation ids are assigned afresh.
        let mut next = Scene::default();
        next.insert_animated_sprite(sprite(200., true), spin());
        next.replay(0..scene.len(), &scene);
        next.finish();
        assert_eq!(animated_sprite_xs(&next), [200., 4.]);

        // A quarter turn: only the animated sprites move.
        next.advance_animations(Duration::from_millis(500));
        for sprite in &next.monochrome_sprites {
            let [[cos, _], [sin, _]] = sprite.transformation.rotation_scale;
            let expected = if sprite.animation == 0 { (1., 0.) } else { (0., 1.) };
            assert!((cos - expected.0).abs() < 1e-5 && (sin - expected.1).abs() < 1e-5);
        }

        next.clear();
        assert!(!next.has_animations());
    }

    #[test]
    fn sort_in_place_matches_stable_sort_by_key() {
        // (key, id) pairs; ties on key must keep id order.
        let mut seed = 0x9e37_79b9_u32;
        let mut items: Vec<(u32, u32)> = (0..500)
            .map(|id| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed % 37, id)
            })
            .collect();
        let mut expected = items.clone();
        expected.sort_by_key(|item| item.0);

        sort_in_place(&mut items, &mut Vec::new(), |item| (item.0, 0));
        assert_eq!(items, expected);

        // Already sorted input is left alone.
        sort_in_place(&mut items, &mut Vec::new(), |item| (item.0, 0));
        assert_eq!(items, expected);
    }
}
