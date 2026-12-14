use std::io::Cursor;
use std::sync::Arc;

use exception::Exception;
use exception::exception;
use gpui::RenderImage;
use image::DynamicImage;
use image::Frame;
use image::ImageFormat;
use image::Rgba;
use image::codecs::gif::GifDecoder;
use image::codecs::webp::WebPDecoder;

/// Limit for a still image's decoder output and for its RGBA copy.
const MAX_DECODED_IMAGE_BYTES: u64 = 512 * 1024 * 1024;

/// Limit for one frame of a GIF or animated WebP. Lower because every frame is kept in memory.
const MAX_DECODED_ANIMATION_FRAME_BYTES: u64 = 128 * 1024 * 1024;

fn rgba_bytes(width: u32, height: u32) -> u64 {
    (u64::from(width) * u64::from(height)).saturating_mul(4)
}

/// Checks the header before anything is allocated; `image` enforces limits only in `ImageReader::decode`.
fn check_decoded_size(decoder: &impl image::ImageDecoder, max_decoded_bytes: u64) -> Result<(), Exception> {
    let (width, height) = decoder.dimensions();
    let required_bytes = decoder.total_bytes().max(rgba_bytes(width, height));
    if required_bytes > max_decoded_bytes {
        return Err(exception!(
            "image of {width}x{height} pixels needs {required_bytes} bytes to decode, which exceeds the limit of \
             {max_decoded_bytes} bytes"
        ));
    }
    Ok(())
}

fn decode_static_image(bytes: &[u8], format: ImageFormat, max_decoded_bytes: u64) -> Result<Vec<Frame>, Exception> {
    let decoder = image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_decoder()
        .map_err(|error| exception!(source = error, "could not create {format:?} decoder"))?;
    decode_static_image_from_decoder(decoder, max_decoded_bytes)
}

fn decode_static_image_from_decoder(
    mut decoder: impl image::ImageDecoder,
    max_decoded_bytes: u64,
) -> Result<Vec<Frame>, Exception> {
    check_decoded_size(&decoder, max_decoded_bytes)?;
    let orientation =
        decoder.orientation().map_err(|error| exception!(source = error, "could not read image orientation"))?;
    let mut image =
        DynamicImage::from_decoder(decoder).map_err(|error| exception!(source = error, "could not decode image"))?;
    image.apply_orientation(orientation);

    let mut data = image.into_rgba8();
    for pixel in data.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }

    Ok(vec![Frame::new(data)])
}

fn decode_animated_frames<'a>(
    decoder: impl image::AnimationDecoder<'a> + image::ImageDecoder,
    format_name: &str,
    max_frame_bytes: u64,
) -> Result<Vec<Frame>, Exception> {
    check_decoded_size(&decoder, max_frame_bytes)?;
    let mut frames = Vec::new();

    for frame in decoder.into_frames() {
        match frame {
            Ok(mut frame) => {
                // Convert from RGBA to BGRA.
                for pixel in frame.buffer_mut().as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
                frames.push(frame);
            }
            // Fail the whole image instead of showing an animation with frames missing.
            Err(image::ImageError::Limits(error)) => {
                return Err(exception!(source = error, "{format_name} frame exceeds the limit"));
            }
            Err(err) => {
                log::debug!("Skipping {format_name} frame due to decode error: {err:#}");
            }
        }
    }

    if frames.is_empty() {
        return Err(exception!("{format_name} could not be decoded: all frames failed"));
    }

    Ok(frames)
}

fn decode_gif_image(bytes: &[u8], max_frame_bytes: u64) -> Result<Vec<Frame>, Exception> {
    use image::ImageDecoder as _;

    let mut decoder = GifDecoder::new(Cursor::new(bytes))
        .map_err(|error| exception!(source = error, "could not create GIF decoder"))?;
    // A GIF frame can be larger than the canvas, and the decoder has no limits by default.
    // It holds the frame and up to two canvases at once.
    let (width, height) = decoder.dimensions();
    let mut limits = image::Limits::no_limits();
    limits.max_alloc = Some(rgba_bytes(width, height).saturating_mul(2).saturating_add(max_frame_bytes));
    decoder.set_limits(limits).map_err(|error| exception!(source = error, "GIF exceeds the limit"))?;
    decode_animated_frames(decoder, "GIF", max_frame_bytes)
}

fn decode_webp_image(bytes: &[u8], max_decoded_bytes: u64, max_frame_bytes: u64) -> Result<Vec<Frame>, Exception> {
    let mut decoder = WebPDecoder::new(Cursor::new(bytes))
        .map_err(|error| exception!(source = error, "could not create WebP decoder"))?;

    if decoder.has_animation() {
        decoder.set_background_color(Rgba([0, 0, 0, 0])).ok();
        decode_animated_frames(decoder, "WebP", max_frame_bytes)
    } else {
        decode_static_image_from_decoder(decoder, max_decoded_bytes)
    }
}

/// Decodes a PNG, JPEG, GIF or WebP into pixels; blocking, so run it off the main thread.
pub(crate) fn decode_raster(bytes: &[u8], format: ImageFormat) -> Result<Arc<RenderImage>, Exception> {
    let frames = match format {
        ImageFormat::Gif => decode_gif_image(bytes, MAX_DECODED_ANIMATION_FRAME_BYTES)?,
        ImageFormat::WebP => decode_webp_image(bytes, MAX_DECODED_IMAGE_BYTES, MAX_DECODED_ANIMATION_FRAME_BYTES)?,
        _ => decode_static_image(bytes, format, MAX_DECODED_IMAGE_BYTES)?,
    };
    Ok(Arc::new(RenderImage::new(frames)))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use gpui::size;
    use image::ImageFormat;

    use super::decode_gif_image;
    use super::decode_raster;
    use super::decode_static_image;
    use super::decode_webp_image;

    // 1x1 2-frame animated WebP (frame 0: red, frame 1: blue, 100ms delay each).
    const ANIMATED_WEBP: &[u8] = &[
        82, 73, 70, 70, 192, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 88, 10, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 65,
        78, 73, 77, 6, 0, 0, 0, 255, 255, 255, 255, 0, 0, 65, 78, 77, 70, 72, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        0, 100, 0, 0, 2, 86, 80, 56, 32, 48, 0, 0, 0, 208, 1, 0, 157, 1, 42, 1, 0, 1, 0, 2, 0, 52, 37, 160, 2, 116,
        186, 1, 248, 0, 3, 176, 0, 254, 240, 196, 11, 255, 32, 185, 97, 117, 200, 215, 255, 32, 63, 228, 7, 252, 128,
        255, 248, 242, 0, 0, 0, 65, 78, 77, 70, 68, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 100, 0, 0, 0, 86, 80,
        56, 32, 44, 0, 0, 0, 148, 1, 0, 157, 1, 42, 1, 0, 1, 0, 0, 0, 52, 37, 160, 2, 116, 186, 0, 3, 152, 0, 254, 249,
        147, 111, 255, 144, 31, 255, 144, 31, 255, 144, 31, 255, 32, 63, 226, 23, 123, 32, 48, 0,
    ];

    /// A GIF whose canvas has the given size and whose single frame is 1x1.
    fn gif_with_canvas(width: u16, height: u16) -> Vec<u8> {
        let [width_low, width_high] = width.to_le_bytes();
        let [height_low, height_high] = height.to_le_bytes();
        let mut bytes = b"GIF89a".to_vec();
        // Logical screen descriptor, with a global color table of two entries.
        bytes.extend_from_slice(&[width_low, width_high, height_low, height_high, 0x80, 0, 0]);
        // Global color table: black and white.
        bytes.extend_from_slice(&[0, 0, 0, 0xFF, 0xFF, 0xFF]);
        // Image descriptor of a 1x1 frame at the origin.
        bytes.extend_from_slice(&[0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0]);
        // LZW-compressed pixel data, then the trailer.
        bytes.extend_from_slice(&[0x02, 0x02, 0x44, 0x01, 0x00, 0x3B]);
        bytes
    }

    /// A PNG of an 8-bit RGBA image of the given size, with an empty data chunk.
    fn png_without_pixels(width: u32, height: u32) -> Vec<u8> {
        fn push_chunk(bytes: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
            let mut crc = u32::MAX;
            for byte in kind.iter().chain(data) {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
                }
            }
            bytes.extend_from_slice(&(data.len() as u32).to_be_bytes());
            bytes.extend_from_slice(&kind);
            bytes.extend_from_slice(data);
            bytes.extend_from_slice(&(!crc).to_be_bytes());
        }

        let mut header = Vec::new();
        header.extend_from_slice(&width.to_be_bytes());
        header.extend_from_slice(&height.to_be_bytes());
        header.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        push_chunk(&mut bytes, *b"IHDR", &header);
        push_chunk(&mut bytes, *b"IDAT", &[]);
        bytes
    }

    fn assert_too_large<T>(result: Result<T, exception::Exception>) {
        match result {
            Err(error) => assert!(error.message.contains("exceeds the limit"), "{}", error.message),
            Ok(_) => panic!("expected a size limit error"),
        }
    }

    #[test]
    fn decode_static_image_rejects_a_header_over_the_limit() {
        // 2x2 RGBA needs 16 bytes; the check comes before the missing pixel data is read.
        let bytes = png_without_pixels(2, 2);
        assert_too_large(decode_static_image(&bytes, ImageFormat::Png, 15));
        let Err(error) = decode_static_image(&bytes, ImageFormat::Png, 16) else { panic!("no pixels decoded") };
        assert_eq!(error.message, "could not decode image");
    }

    #[test]
    fn decode_webp_image_limits_each_animation_frame() {
        // The limit applies to one 1x1 frame, not to both; an animation ignores the still image limit.
        assert_eq!(decode_webp_image(ANIMATED_WEBP, 0, 4).unwrap().len(), 2);
        assert_too_large(decode_webp_image(ANIMATED_WEBP, u64::MAX, 3));
    }

    #[test]
    fn decode_gif_image_limits_the_canvas() {
        assert_eq!(decode_gif_image(&gif_with_canvas(1, 1), 4).unwrap().len(), 1);
        assert_too_large(decode_gif_image(&gif_with_canvas(1, 1), 3));
        // A frame smaller than the canvas is composited into a canvas-sized buffer.
        assert_eq!(decode_gif_image(&gif_with_canvas(2, 2), 16).unwrap().len(), 1);
        assert_too_large(decode_gif_image(&gif_with_canvas(2, 2), 15));
    }

    #[test]
    fn decode_raster_rejects_oversized_headers_before_decoding() {
        // 12000x12000 needs 576 MB as RGBA, over the limit for still images.
        assert_too_large(decode_raster(&png_without_pixels(12000, 12000), ImageFormat::Png));
        // 6000x6000 needs 144 MB, over the limit for animation frames.
        assert_too_large(decode_raster(&gif_with_canvas(6000, 6000), ImageFormat::Gif));
    }

    #[test]
    fn decode_raster_uses_the_decoder_of_the_given_format() {
        decode_raster(&gif_with_canvas(1, 1), ImageFormat::Png).unwrap_err();
        assert_eq!(decode_raster(&gif_with_canvas(1, 1), ImageFormat::Gif).unwrap().size(0), size(1.into(), 1.into()));
        assert_eq!(decode_raster(ANIMATED_WEBP, ImageFormat::WebP).unwrap().size(0), size(1.into(), 1.into()));
    }

    #[test]
    fn decode_webp_image_keeps_frame_delays() {
        let frames = decode_webp_image(ANIMATED_WEBP, u64::MAX, u64::MAX).unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(Duration::from(frames[0].delay()), Duration::from_millis(100));
        assert_eq!(Duration::from(frames[1].delay()), Duration::from_millis(100));
    }

    #[test]
    fn decode_webp_image_frames_are_bgra() {
        let frames = decode_webp_image(ANIMATED_WEBP, u64::MAX, u64::MAX).unwrap();
        assert_eq!(frames.len(), 2);
        // Frame 0 is red, so after the RGBA -> BGRA swap the red channel is last of the colour bytes.
        let pixel = frames[0].buffer().as_raw();
        assert!(pixel[2] > 200 && pixel[0] < 50, "expected BGRA red, got {pixel:?}");
    }

    #[test]
    fn decode_webp_image_rejects_garbage() {
        let Err(error) = decode_webp_image(b"not a webp", u64::MAX, u64::MAX) else { panic!("garbage decoded") };
        assert_eq!(error.message, "could not create WebP decoder");
    }

    #[test]
    fn decode_gif_image_rejects_garbage() {
        let Err(error) = decode_gif_image(b"not a gif", u64::MAX) else { panic!("garbage decoded") };
        assert_eq!(error.message, "could not create GIF decoder");
        assert!(error.source.is_some());
    }

    #[test]
    fn decode_static_image_rejects_garbage() {
        let Err(error) = decode_static_image(b"not a png", ImageFormat::Png, u64::MAX) else {
            panic!("garbage decoded")
        };
        assert_eq!(error.message, "could not create Png decoder");
    }
}
