use std::fmt;
use std::hash::BuildHasher as _;
use std::hash::Hash;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::SeqCst;

use image::Delay;
use image::Frame;
use smallvec::SmallVec;

use crate::DevicePixels;
use crate::Pixels;
use crate::Size;
use crate::size;

/// A unique identifier for the image cache.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub(crate) struct ImageId(usize);

#[derive(PartialEq, Eq, Hash, Clone)]
pub struct RenderImageParams {
    pub(crate) image_id: ImageId,
    pub(crate) frame_index: usize,
}

/// A cached and processed image, in BGRA format.
pub struct RenderImage {
    /// The ID associated with this image.
    pub(crate) id: ImageId,
    /// The scale factor of this image on render.
    pub(crate) scale_factor: f32,
    data: SmallVec<[Frame; 1]>,
}

impl PartialEq for RenderImage {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for RenderImage {}

impl RenderImage {
    /// Wraps decoded frames, each BGRA with straight alpha.
    pub fn new(data: impl Into<SmallVec<[Frame; 1]>>) -> Self {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

        Self { id: ImageId(NEXT_ID.fetch_add(1, SeqCst)), scale_factor: 1.0, data: data.into() }
    }

    /// The frame's pixels as BGRA bytes with straight alpha.
    pub fn as_bytes(&self, frame_index: usize) -> Option<&[u8]> {
        self.data.get(frame_index).map(|frame| frame.buffer().as_raw().as_slice())
    }

    /// Get the size of this image, in pixels.
    pub fn size(&self, frame_index: usize) -> Size<DevicePixels> {
        self.data.get(frame_index).map_or_default(|frame| {
            let (width, height) = frame.buffer().dimensions();
            size(width.into(), height.into())
        })
    }

    /// Get the size of this image, in pixels for display, adjusted for the scale factor.
    pub(crate) fn render_size(&self, frame_index: usize) -> Size<Pixels> {
        self.size(frame_index).map(|v| (v.0 as f32 / self.scale_factor).into())
    }

    /// Get the delay of this frame from the previous.
    pub(crate) fn delay(&self, frame_index: usize) -> Delay {
        self.data.get(frame_index).map_or_else(|| Delay::from_numer_denom_ms(100, 1), Frame::delay)
    }

    /// Get the number of frames for this image.
    pub(crate) fn frame_count(&self) -> usize {
        self.data.len()
    }
}

impl fmt::Debug for RenderImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImageData")
            .field("id", &self.id)
            .field("size", &self.data.first().map(|f| f.buffer().dimensions()))
            .finish()
    }
}

/// Use a quick, non-cryptographically secure hash function to get an identifier from data.
pub fn hash<T: Hash>(data: &T) -> u64 {
    rustc_hash::FxBuildHasher.hash_one(data)
}
