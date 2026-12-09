//! Classifies file contents as text or binary and decodes text of any
//! supported encoding into UTF-8, both whole and as a stream.

use std::io;
use std::io::Read;

use async_macos::yield_now;
use chardetng::EncodingDetector;
use chardetng::Iso2022JpDetection;
use chardetng::Utf8Detection;
use encoding_rs::CoderResult;
use encoding_rs::Decoder;
use encoding_rs::Encoding;
use encoding_rs::UTF_16BE;
use encoding_rs::UTF_16LE;
use exception::Exception;
use exception::exception;

/// Number of leading bytes that [`analyze_byte_content`] inspects.
pub const FILE_ANALYSIS_BYTES: usize = 1024;

const DECODING_BLOCK_BYTES: usize = 64 * 1024;

pub fn read_byte_header(reader: &mut dyn Read) -> io::Result<(Vec<u8>, bool)> {
    let mut header = vec![0; FILE_ANALYSIS_BYTES];
    let mut length = 0;
    while length < header.len() {
        let read = match reader.read(&mut header[length..]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if read == 0 {
            header.truncate(length);
            return Ok((header, true));
        }
        length += read;
    }
    Ok((header, false))
}

/// Inspects the start of a file.
/// Returns the BOM encoding, if any, and otherwise the [`ByteContent`] classification of the prefix.
pub fn decode_byte_header(prefix: &[u8]) -> (Option<&'static Encoding>, ByteContent) {
    if let Some((encoding, _bom_len)) = Encoding::for_bom(prefix) {
        return (Some(encoding), ByteContent::Unknown);
    }
    (None, analyze_byte_content(prefix))
}

/// Decodes a whole file into UTF-8, detecting its encoding.
/// Fails when the bytes are classified as [`ByteContent::Binary`].
pub fn decode_text(bytes: Vec<u8>) -> Result<String, Exception> {
    let (bom_encoding, byte_content) = decode_byte_header(&bytes);
    if let Some(encoding) = bom_encoding {
        let (text, _) = encoding.decode_with_bom_removal(&bytes);
        return Ok(text.into_owned());
    }

    if let Some(encoding) = byte_content.encoding() {
        let (text, _, _) = encoding.decode(&bytes);
        return Ok(text.into_owned());
    }
    if !(byte_content != ByteContent::Binary) {
        return Err(exception!("Binary files cannot be decoded into text"));
    }

    match String::from_utf8(bytes) {
        Ok(text) if !text.contains('\x1b') => Ok(text),
        Ok(text) => Ok(decode_with_detected_encoding(text.as_bytes())),
        Err(error) => Ok(decode_with_detected_encoding(error.as_bytes())),
    }
}

pub async fn detect_encoding(reader: &mut (dyn Read + Send)) -> io::Result<&'static Encoding> {
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Allow);
    let mut block = vec![0; DECODING_BLOCK_BYTES];
    let mut length = 0;
    loop {
        let read = match reader.read(&mut block[length..]) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if read == 0 {
            detector.feed(&block[..length], true);
            return Ok(detector.guess(None, Utf8Detection::Allow));
        }
        length += read;
        if length == block.len() {
            detector.feed(&block, false);
            yield_now().await;
            length = 0;
        }
    }
}

/// A [`Read`] adapter that transcodes its source into UTF-8 block by block, with bounded memory.
pub struct DecodingReader<'a> {
    inner: &'a mut (dyn Read + Send),
    decoder: Decoder,
    input: Vec<u8>,
    output: Vec<u8>,
    output_position: usize,
    finished: bool,
}

impl<'a> DecodingReader<'a> {
    pub fn new(inner: &'a mut (dyn Read + Send), encoding: &'static Encoding) -> Self {
        Self {
            inner,
            decoder: encoding.new_decoder(),
            input: vec![0; DECODING_BLOCK_BYTES],
            output: Vec::new(),
            output_position: 0,
            finished: false,
        }
    }

    fn fill_output(&mut self) -> io::Result<()> {
        self.output.clear();
        self.output_position = 0;
        let read = self.inner.read(&mut self.input)?;
        self.finished = read == 0;
        decode_block(&mut self.decoder, &self.input[..read], self.finished, &mut self.output)
    }
}

impl Read for DecodingReader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        while self.output_position == self.output.len() {
            if self.finished {
                return Ok(0);
            }
            match self.fill_output() {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                result => result?,
            }
        }

        let available = &self.output[self.output_position..];
        let count = available.len().min(buffer.len());
        buffer[..count].copy_from_slice(&available[..count]);
        self.output_position += count;
        Ok(count)
    }
}

/// Verdict of [`analyze_byte_content`] on a file prefix.
#[derive(Debug, PartialEq, Eq)]
pub enum ByteContent {
    /// UTF-16 little-endian text without a BOM.
    Utf16Le,
    /// UTF-16 big-endian text without a BOM.
    Utf16Be,
    /// Not text; the file must not be decoded or searched.
    Binary,
    /// Text in UTF-8 or some yet unknown encoding.
    Unknown,
}

impl ByteContent {
    /// The encoding this classification pins down, if any.
    pub fn encoding(&self) -> Option<&'static Encoding> {
        match self {
            Self::Utf16Le => Some(UTF_16LE),
            Self::Utf16Be => Some(UTF_16BE),
            Self::Binary | Self::Unknown => None,
        }
    }
}

/// Prefers UTF-16 when many bytes are NUL, otherwise uses a text-likeness heuristic.
fn analyze_byte_content(bytes: &[u8]) -> ByteContent {
    if bytes.len() < 2 {
        return ByteContent::Unknown;
    }

    if has_binary_header(bytes, KNOWN_BINARY_HEADERS) {
        return ByteContent::Binary;
    }

    let limit = bytes.len().min(FILE_ANALYSIS_BYTES);
    let mut even_null_count = 0_usize;
    let mut odd_null_count = 0_usize;
    let mut non_text_like_count = 0_usize;

    for (i, &byte) in bytes[..limit].iter().enumerate() {
        if byte == 0 {
            if i % 2 == 0 {
                even_null_count += 1;
            } else {
                odd_null_count += 1;
            }
            non_text_like_count += 1;
            continue;
        }

        let is_text_like = matches!(byte, b'\t' | b'\n' | b'\r' | 0x0C | 0x20..=0x7E | 0x80..=0xBF | 0xC2..=0xF4);

        if !is_text_like {
            non_text_like_count += 1;
        }
    }

    let total_null_count = even_null_count + odd_null_count;
    let has_significant_nulls = total_null_count > 0 && total_null_count >= limit / 16;
    let nulls_skew_to_even = even_null_count > odd_null_count * 4;
    let nulls_skew_to_odd = odd_null_count > even_null_count * 4;

    if has_significant_nulls {
        let sample = &bytes[..limit];

        // UTF-16BE ASCII: [0x00, char] — nulls at even positions (high byte first)
        // UTF-16LE ASCII: [char, 0x00] — nulls at odd positions (low byte first)

        if nulls_skew_to_even && is_plausible_utf16_text(sample, false) {
            return ByteContent::Utf16Be;
        }

        if nulls_skew_to_odd && is_plausible_utf16_text(sample, true) {
            return ByteContent::Utf16Le;
        }

        return ByteContent::Binary;
    }

    if has_binary_header(bytes, ADDITIONAL_BINARY_HEADERS)
        || is_bitmap_header(bytes)
        || is_gguf_header(bytes)
        || is_safetensors_header(bytes)
    {
        return ByteContent::Binary;
    }

    if total_null_count == 0 || non_text_like_count * 100 < limit * 8 {
        ByteContent::Unknown
    } else {
        ByteContent::Binary
    }
}

fn decode_block(decoder: &mut Decoder, block: &[u8], last: bool, output: &mut Vec<u8>) -> io::Result<()> {
    let capacity = decoder
        .max_utf8_buffer_length(block.len())
        .ok_or_else(|| io::Error::new(io::ErrorKind::OutOfMemory, "decoded block is too large"))?;
    let start = output.len();
    output.resize(start + capacity, 0);
    let (result, consumed, written, _) = decoder.decode_to_utf8(block, &mut output[start..], last);
    output.truncate(start + written);
    if result != CoderResult::InputEmpty || consumed != block.len() {
        return Err(io::Error::other("decoder did not consume the whole block"));
    }
    Ok(())
}

fn decode_with_detected_encoding(bytes: &[u8]) -> String {
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Allow);
    detector.feed(bytes, true);
    let encoding = detector.guess(None, Utf8Detection::Allow);
    let (text, _, _) = encoding.decode(bytes);
    text.into_owned()
}

const KNOWN_BINARY_HEADERS: &[&[u8]] = &[
    b"%PDF-",             // PDF
    b"GIF87a",            // GIF87a
    b"GIF89a",            // GIF89a
    b"ID3",               // MP3 with ID3v2 tag
    b"IWAD",              // Doom IWAD archive
    b"OggS",              // OGG (Vorbis, Opus, FLAC)
    b"PK\x03\x04",        // ZIP local header
    b"PK\x05\x06",        // ZIP end of central directory
    b"PK\x07\x08",        // ZIP spanning/splitting
    b"PWAD",              // Doom PWAD archive
    b"RIFF",              // WAV, AVI, WebP
    b"fLaC",              // FLAC
    b"\x89PNG\r\n\x1a\n", // PNG
    b"\xFF\xD8\xFF",      // JPEG
    b"\xFF\xF2",          // MP3 frame sync (MPEG2 Layer3)
    b"\xFF\xF3",          // MP3 frame sync (MPEG2 Layer3)
    b"\xFF\xFA",          // MP3 frame sync (MPEG1 Layer3)
    b"\xFF\xFB",          // MP3 frame sync (MPEG1 Layer3)
];

const ADDITIONAL_BINARY_HEADERS: &[&[u8]] = &[
    b"\x00\x00\x00\x0CJXL \r\n\x87\n", // JPEG XL container
    b"\x00\x00\x00\x0CjP  ",           // JPEG 2000
    b"\x00\x00\x01\x00",               // Windows ICO
    b"\x00\x00\x02\x00",               // Windows CUR
    b"\x00\x01\x00\x00\x00",           // TrueType font
    b"\x00asm",                        // WebAssembly
    b"\x04\x22\x4D\x18",               // LZ4 frame
    b"\x1A\x45\xDF\xA3",               // Matroska, WebM
    b"\x1F\x8B\x08",                   // gzip
    b"7z\xBC\xAF\x27\x1C",             // 7-Zip
    b"8BPS\x00",                       // Photoshop PSD
    b"DDS |\x00\x00\x00",              // DirectDraw Surface
    b"II*\x00",                        // TIFF little-endian
    b"Kaydara FBX Binary  \x00",       // FBX binary
    b"MM\x00*",                        // TIFF big-endian
    b"MSCF\x00\x00\x00\x00",           // Microsoft Cabinet
    b"OTTO\x00",                       // OpenType font with CFF outlines
    b"Rar!\x1A\x07",                   // RAR
    b"SQLite format 3\x00",            // SQLite database
    b"glTF\x01\x00\x00\x00",           // Binary glTF 1
    b"glTF\x02\x00\x00\x00",           // Binary glTF 2
    b"\x7FELF",                        // ELF
    b"\x89HDF\r\n\x1a\n",              // HDF5
    b"\x93NUMPY\x01\x00",              // NumPy array
    b"\x93NUMPY\x02\x00",
    b"\x93NUMPY\x03\x00",
    b"\x95\x04\x12\xDE",                 // gettext MO big-endian
    b"\xA1\xB2\xC3\xD4\x00\x02\x00\x04", // pcap big-endian
    b"\xABKTX 11\xBB\r\n\x1A\n",         // KTX texture
    b"\xABKTX 20\xBB\r\n\x1A\n",
    b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1", // OLE2 compound file (legacy MS Office)
    b"\xD4\xC3\xB2\xA1\x02\x00\x04\x00", // pcap little-endian
    b"\xDE\x12\x04\x95",                 // gettext MO little-endian
    b"\xFD7zXZ\x00",                     // xz
];

fn has_binary_header(bytes: &[u8], headers: &[&[u8]]) -> bool {
    let index = headers.partition_point(|header| *header <= bytes);
    headers[..index].last().is_some_and(|header| bytes.starts_with(header))
}

fn is_gguf_header(bytes: &[u8]) -> bool {
    bytes.starts_with(b"GGUF") && bytes.get(5..8) == Some(&[0, 0, 0])
}

fn is_bitmap_header(bytes: &[u8]) -> bool {
    bytes.starts_with(b"BM") && bytes.get(6..10) == Some(&[0, 0, 0, 0])
}

fn is_safetensors_header(bytes: &[u8]) -> bool {
    bytes.get(3..8) == Some(&[0, 0, 0, 0, 0]) && bytes.get(8) == Some(&b'{')
}

// NUL skew alone also matches binary with small 16-bit values (e.g. PCM audio), so reject
// decodes with many control-range code units or unpaired surrogates, which real text lacks.
fn is_plausible_utf16_text(bytes: &[u8], little_endian: bool) -> bool {
    let mut suspicious_count = 0_usize;
    let mut word_like_count = 0_usize;
    let mut total = 0_usize;

    let mut i = 0;
    while let Some(code_unit) = read_u16(bytes, i, little_endian) {
        total += 1;

        match code_unit {
            0x0009 | 0x000A | 0x000C | 0x000D => {}
            0x0020 | 0x0030..=0x0039 | 0x0041..=0x005A | 0x0061..=0x007A => {
                word_like_count += 1;
            }
            // C0/C1 control characters, non-characters, and low surrogates without a preceding high surrogate
            0x0000..=0x001F | 0x007F..=0x009F | 0xFFFE | 0xFFFF | 0xDC00..=0xDFFF => suspicious_count += 1,
            0xD800..=0xDBFF => {
                let next_offset = i + 2;
                let has_low_surrogate =
                    read_u16(bytes, next_offset, little_endian).is_some_and(|next| (0xDC00..=0xDFFF).contains(&next));
                if has_low_surrogate {
                    total += 1;
                    word_like_count += 2;
                    i += 2;
                } else {
                    suspicious_count += 1;
                }
            }
            0x0100.. => word_like_count += 1,
            _ => {}
        }

        i += 2;
    }

    if total == 0 {
        return false;
    }

    // Real UTF-16 text has near-zero control characters; binary data with
    // small 16-bit values typically exceeds 5%. 2% provides a safe margin.
    let low_control_ratio = suspicious_count * 100 < total * 2;

    // Binary interleaving ASCII fragments with tag bytes dodges the control check but has few word chars;
    // code units above Latin-1 count as word-like so non-ASCII scripts still pass.
    let enough_word_chars = word_like_count * 100 >= total * 30;

    low_control_ratio && enough_word_chars
}

fn read_u16(bytes: &[u8], offset: usize, little_endian: bool) -> Option<u16> {
    let pair = [*bytes.get(offset)?, *bytes.get(offset + 1)?];
    if little_endian {
        return Some(u16::from_le_bytes(pair));
    }
    Some(u16::from_be_bytes(pair))
}

#[cfg(test)]
mod tests {
    use encoding_rs::ISO_2022_JP;
    use encoding_rs::SHIFT_JIS;

    use super::*;

    const JAPANESE: &str = "日本語のテキストです。これは文字コード判定のテストです。";

    #[test]
    fn decode_text_detects_iso_2022_jp() {
        let (bytes, _, _) = ISO_2022_JP.encode(JAPANESE);
        let decoded = decode_text(bytes.into_owned()).unwrap();
        assert_eq!(decoded, JAPANESE);
    }

    #[test]
    fn decode_with_detected_encoding_detects_shift_jis() {
        let (bytes, _, _) = SHIFT_JIS.encode(JAPANESE);
        let decoded = decode_with_detected_encoding(&bytes);
        assert_eq!(decoded, JAPANESE);
    }

    #[test]
    fn decode_with_detected_encoding_allows_utf8() {
        let decoded = decode_with_detected_encoding(JAPANESE.as_bytes());
        assert_eq!(decoded, JAPANESE);
    }
}
