use std::cmp;
use std::ops::Range;

use heapless::String as ArrayString;
use sum_tree::Bias;
use unicode_segmentation::GraphemeCursor;

use crate::OffsetUtf16;
use crate::Point;
use crate::PointUtf16;
use crate::TextSummary;
use crate::Unclipped;

pub(crate) type Bitmap = u128;

pub(crate) const MIN_BASE: usize = MAX_BASE / 2;
pub(crate) const MAX_BASE: usize = Bitmap::BITS as usize;

#[derive(Clone, Debug, Default)]
pub struct Chunk {
    /// If bit[i] is set, then the character at index i is the start of a UTF-8 character in the
    /// text.
    chars: Bitmap,
    /// Bit[i] is set at each UTF-8 char start, and bit[i+1] too if it takes two UTF-16 code units, so the
    /// popcount is the UTF-16 length.
    chars_utf16: Bitmap,
    /// If bit[i] is set, then the character at index i is an ascii newline.
    newlines: Bitmap,
    /// If bit[i] is set, then the character at index i is an ascii tab.
    tabs: Bitmap,
    pub(crate) text: ArrayString<MAX_BASE, u8>,
}

#[inline(always)]
const fn saturating_shl_mask(offset: u32) -> Bitmap {
    (1 as Bitmap).unbounded_shl(offset).wrapping_sub(1)
}

#[inline(always)]
const fn saturating_shr_mask(offset: u32) -> Bitmap {
    !Bitmap::MAX.unbounded_shr(offset)
}

impl Chunk {
    pub const MASK_BITS: usize = Bitmap::BITS as usize;

    #[inline(always)]
    pub(crate) fn new(text: &str) -> Self {
        const CHUNK_SIZE: usize = 8;

        let text = {
            let mut buf = ArrayString::new();
            buf.push_str(text).expect("text fits in chunk");
            buf
        };

        let mut chars_bytes = [0; MAX_BASE / CHUNK_SIZE];
        let mut newlines_bytes = [0; MAX_BASE / CHUNK_SIZE];
        let mut tabs_bytes = [0; MAX_BASE / CHUNK_SIZE];
        let mut chars_utf16_bytes = [0; MAX_BASE / CHUNK_SIZE];

        let mut chunk_ix = 0;

        let mut bytes = text.as_bytes();
        while !bytes.is_empty() {
            let (chunk, rest) = bytes.split_at(bytes.len().min(CHUNK_SIZE));
            bytes = rest;

            let mut chars = 0;
            let mut newlines = 0;
            let mut tabs = 0;
            let mut chars_utf16 = 0;

            for (ix, &b) in chunk.iter().enumerate() {
                chars |= (is_utf8_char_boundary(b) as u8) << ix;
                newlines |= ((b == b'\n') as u8) << ix;
                tabs |= ((b == b'\t') as u8) << ix;
                // A first byte >= 240 starts a 4-byte code point, which takes two UTF-16 code units.
                chars_utf16 |= ((b >= 240) as u8) << ix;
            }

            chars_bytes[chunk_ix] = chars;
            newlines_bytes[chunk_ix] = newlines;
            tabs_bytes[chunk_ix] = tabs;
            chars_utf16_bytes[chunk_ix] = chars_utf16;

            chunk_ix += 1;
        }

        let chars = Bitmap::from_le_bytes(chars_bytes);

        Chunk {
            text,
            chars,
            chars_utf16: (Bitmap::from_le_bytes(chars_utf16_bytes) << 1) | chars,
            newlines: Bitmap::from_le_bytes(newlines_bytes),
            tabs: Bitmap::from_le_bytes(tabs_bytes),
        }
    }

    #[inline(always)]
    pub(crate) fn push_str(&mut self, text: &str) {
        self.append(Chunk::new(text).as_slice());
    }

    #[inline(always)]
    pub(crate) fn prepend_str(&mut self, text: &str) {
        self.prepend(Chunk::new(text).as_slice());
    }

    #[inline(always)]
    pub(crate) fn append(&mut self, slice: ChunkSlice) {
        if slice.is_empty() {
            return;
        }

        let base_ix = self.text.len();
        self.chars |= slice.chars << base_ix;
        self.chars_utf16 |= slice.chars_utf16 << base_ix;
        self.newlines |= slice.newlines << base_ix;
        self.tabs |= slice.tabs << base_ix;
        self.text.push_str(slice.text).expect("slice fits in chunk");
    }

    #[inline(always)]
    fn prepend(&mut self, slice: ChunkSlice) {
        if slice.is_empty() {
            return;
        }
        if self.text.is_empty() {
            *self = Chunk::new(slice.text);
            return;
        }

        let shift = slice.text.len();
        self.chars = slice.chars | (self.chars << shift);
        self.chars_utf16 = slice.chars_utf16 | (self.chars_utf16 << shift);
        self.newlines = slice.newlines | (self.newlines << shift);
        self.tabs = slice.tabs | (self.tabs << shift);

        let mut new_text = ArrayString::<MAX_BASE, u8>::new();
        new_text.push_str(slice.text).expect("slice fits in chunk");
        new_text.push_str(&self.text).expect("slice fits in chunk");
        self.text = new_text;
    }

    #[inline(always)]
    pub(crate) fn as_slice(&self) -> ChunkSlice<'_> {
        ChunkSlice {
            chars: self.chars,
            chars_utf16: self.chars_utf16,
            newlines: self.newlines,
            tabs: self.tabs,
            text: &self.text,
        }
    }

    #[inline(always)]
    pub(crate) fn slice(&self, range: Range<usize>) -> ChunkSlice<'_> {
        self.as_slice().slice(range)
    }

    #[inline(always)]
    pub(crate) const fn chars(&self) -> Bitmap {
        self.chars
    }

    #[inline(always)]
    pub(crate) const fn tabs(&self) -> Bitmap {
        self.tabs
    }

    #[inline(always)]
    pub(crate) const fn newlines(&self) -> Bitmap {
        self.newlines
    }

    #[inline(always)]
    fn is_char_boundary(&self, offset: usize) -> bool {
        (1 as Bitmap).unbounded_shl(offset as u32) & self.chars != 0 || offset == self.text.len()
    }

    #[track_caller]
    #[inline(always)]
    pub(crate) fn assert_char_boundary<const PANIC: bool>(&self, offset: usize) -> bool {
        if self.is_char_boundary(offset) {
            return true;
        }
        if PANIC {
            panic_char_boundary(&self.text, offset);
        }
        log_err_char_boundary(&self.text, offset);
        false
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ChunkSlice<'a> {
    chars: Bitmap,
    chars_utf16: Bitmap,
    newlines: Bitmap,
    tabs: Bitmap,
    text: &'a str,
}

impl From<ChunkSlice<'_>> for Chunk {
    fn from(val: ChunkSlice<'_>) -> Self {
        Chunk {
            chars: val.chars,
            chars_utf16: val.chars_utf16,
            newlines: val.newlines,
            tabs: val.tabs,
            text: val.text.try_into().expect("slice fits in chunk"),
        }
    }
}

impl<'a> ChunkSlice<'a> {
    #[inline(always)]
    pub(crate) const fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    #[inline(always)]
    pub(crate) const fn is_char_boundary(&self, offset: usize) -> bool {
        (1 as Bitmap).unbounded_shl(offset as u32) & self.chars != 0 || offset == self.text.len()
    }

    #[inline(always)]
    pub(crate) const fn split_at(self, mid: usize) -> (ChunkSlice<'a>, ChunkSlice<'a>) {
        if mid == MAX_BASE {
            let left = self;
            let right = ChunkSlice { chars: 0, chars_utf16: 0, newlines: 0, tabs: 0, text: "" };
            (left, right)
        } else {
            let mask = ((1 as Bitmap) << mid) - 1;
            let (left_text, right_text) = self.text.split_at(mid);
            let left = ChunkSlice {
                chars: self.chars & mask,
                chars_utf16: self.chars_utf16 & mask,
                newlines: self.newlines & mask,
                tabs: self.tabs & mask,
                text: left_text,
            };
            let right = ChunkSlice {
                chars: self.chars >> mid,
                chars_utf16: self.chars_utf16 >> mid,
                newlines: self.newlines >> mid,
                tabs: self.tabs >> mid,
                text: right_text,
            };
            (left, right)
        }
    }

    #[inline(always)]
    fn slice(self, mut range: Range<usize>) -> Self {
        if range.start == MAX_BASE {
            Self { chars: 0, chars_utf16: 0, newlines: 0, tabs: 0, text: "" }
        } else {
            if !self.assert_char_boundary::<false>(range.start) {
                range.start = self.text.ceil_char_boundary(range.start);
            }
            if !self.assert_char_boundary::<false>(range.end) {
                range.end =
                    if range.end < range.start { range.start } else { self.text.floor_char_boundary(range.end) };
            }
            let mask = (1 as Bitmap).unbounded_shl(range.end as u32).wrapping_sub(1);
            Self {
                chars: (self.chars & mask) >> range.start,
                chars_utf16: (self.chars_utf16 & mask) >> range.start,
                newlines: (self.newlines & mask) >> range.start,
                tabs: (self.tabs & mask) >> range.start,
                text: &self.text[range],
            }
        }
    }

    #[inline(always)]
    pub(crate) fn text_summary(&self) -> TextSummary {
        let mut chars = 0;
        let (longest_row, longest_row_chars) = self.longest_row(&mut chars);
        TextSummary {
            len: self.len(),
            chars,
            len_utf16: self.len_utf16(),
            lines: self.lines(),
            first_line_chars: self.first_line_chars(),
            last_line_chars: self.last_line_chars(),
            last_line_len_utf16: self.last_line_len_utf16(),
            longest_row,
            longest_row_chars,
        }
    }

    /// Get length in bytes.
    #[inline(always)]
    pub(crate) const fn len(&self) -> usize {
        self.text.len()
    }

    /// Get length in UTF-16 code units.
    #[inline(always)]
    pub(crate) const fn len_utf16(&self) -> OffsetUtf16 {
        OffsetUtf16(self.chars_utf16.count_ones() as usize)
    }

    /// Get point representing number of lines and length of last line.
    #[inline(always)]
    pub(crate) const fn lines(&self) -> Point {
        let row = self.newlines.count_ones();
        let column = self.newlines.leading_zeros() - (Bitmap::BITS - self.text.len() as u32);
        Point::new(row, column)
    }

    /// Get number of chars in first line.
    #[inline(always)]
    const fn first_line_chars(&self) -> u32 {
        (self.chars & saturating_shl_mask(self.newlines.trailing_zeros())).count_ones()
    }

    /// Get number of chars in last line.
    #[inline(always)]
    const fn last_line_chars(&self) -> u32 {
        (self.chars & saturating_shr_mask(self.newlines.leading_zeros())).count_ones()
    }

    /// Get number of UTF-16 code units in last line.
    #[inline(always)]
    pub(crate) const fn last_line_len_utf16(&self) -> u32 {
        (self.chars_utf16 & saturating_shr_mask(self.newlines.leading_zeros())).count_ones()
    }

    /// Get the longest row in the chunk and its length in characters.
    /// Calculate the total number of characters in the chunk along the way.
    #[inline(always)]
    fn longest_row(&self, total_chars: &mut usize) -> (u32, u32) {
        let mut chars = self.chars;
        let mut newlines = self.newlines;
        *total_chars = 0;
        let mut row = 0;
        let mut longest_row = 0;
        let mut longest_row_chars = 0;
        while newlines > 0 {
            let newline_ix = newlines.trailing_zeros();
            let row_chars = (chars & ((1 << newline_ix) - 1)).count_ones() as u8;
            *total_chars += usize::from(row_chars);
            if row_chars > longest_row_chars {
                longest_row = row;
                longest_row_chars = row_chars;
            }

            newlines >>= newline_ix;
            newlines >>= 1;
            chars >>= newline_ix;
            chars >>= 1;
            row += 1;
            *total_chars += 1;
        }

        let row_chars = chars.count_ones() as u8;
        *total_chars += usize::from(row_chars);
        if row_chars > longest_row_chars { (row, row_chars as u32) } else { (longest_row, longest_row_chars as u32) }
    }

    #[inline(always)]
    pub(crate) const fn offset_to_point(&self, offset: usize) -> Point {
        let mask = (1 as Bitmap).unbounded_shl(offset as u32).wrapping_sub(1);
        let row = (self.newlines & mask).count_ones();
        let newline_ix = Bitmap::BITS - (self.newlines & mask).leading_zeros();
        let column = (offset - newline_ix as usize) as u32;
        Point::new(row, column)
    }

    #[inline(always)]
    pub(crate) fn point_to_offset(&self, point: Point) -> usize {
        if point.row > self.lines().row {
            log::error!("point {:?} extends beyond rows for string {:?}", point, self.text);
            return self.len();
        }

        let row_offset_range = self.offset_range_for_row(point.row);
        if point.column > row_offset_range.len() as u32 {
            log::error!("point {:?} extends beyond row for string {:?}", point, self.text);
            row_offset_range.end
        } else {
            row_offset_range.start + point.column as usize
        }
    }

    #[track_caller]
    #[inline(always)]
    fn assert_char_boundary<const PANIC: bool>(&self, offset: usize) -> bool {
        if self.is_char_boundary(offset) {
            return true;
        }
        if PANIC {
            panic_char_boundary(self.text, offset);
        }
        log_err_char_boundary(self.text, offset);
        false
    }

    #[inline(always)]
    pub(crate) fn point_to_offset_utf16(&self, point: Point) -> OffsetUtf16 {
        if point.row > self.lines().row {
            log::error!("point {:?} extends beyond rows for string {:?}", point, self.text);
            return self.len_utf16();
        }
        self.offset_to_offset_utf16(self.point_to_offset(point))
    }

    #[inline(always)]
    pub(crate) const fn offset_to_offset_utf16(&self, offset: usize) -> OffsetUtf16 {
        let mask = (1 as Bitmap).unbounded_shl(offset as u32).wrapping_sub(1);
        OffsetUtf16((self.chars_utf16 & mask).count_ones() as usize)
    }

    #[inline(always)]
    pub(crate) fn offset_utf16_to_offset(&self, target: OffsetUtf16) -> usize {
        if target.0 == 0 {
            0
        } else {
            let chars_utf16 = self.chars_utf16;
            let ix = nth_set_bit(chars_utf16, target.0) + 1;
            if ix == MAX_BASE {
                MAX_BASE
            } else {
                let utf8_additional_len =
                    cmp::min((self.chars_utf16 >> ix).trailing_zeros() as usize, self.text.len() - ix);
                ix + utf8_additional_len
            }
        }
    }

    #[inline(always)]
    pub(crate) const fn offset_to_point_utf16(&self, offset: usize) -> PointUtf16 {
        let mask = saturating_shl_mask(offset as u32);
        let row = (self.newlines & saturating_shl_mask(offset as u32)).count_ones();
        let newline_ix = Bitmap::BITS - (self.newlines & mask).leading_zeros();
        let column =
            if newline_ix as usize == MAX_BASE { 0 } else { ((self.chars_utf16 & mask) >> newline_ix).count_ones() };
        PointUtf16::new(row, column)
    }

    #[inline(always)]
    pub(crate) fn point_to_point_utf16(&self, point: Point) -> PointUtf16 {
        self.offset_to_point_utf16(self.point_to_offset(point))
    }

    #[inline(always)]
    pub(crate) fn point_utf16_to_offset(&self, point: PointUtf16, clip: bool) -> usize {
        let lines = self.lines();
        if point.row > lines.row {
            if !clip {
                log::error!("point {:?} is beyond this chunk's extent {:?}", point, self.text);
            }
            return self.len();
        }

        let row_offset_range = self.offset_range_for_row(point.row);
        let line = self.slice(row_offset_range.clone());
        if point.column > line.last_line_len_utf16() {
            if !clip {
                log::error!("point {:?} is beyond the end of the line in chunk {:?}", point, self.text);
            }
            return row_offset_range.end;
        }

        let mut offset = row_offset_range.start;
        if point.column > 0 {
            offset += line.offset_utf16_to_offset(OffsetUtf16(point.column as usize));
            if !self.text.is_char_boundary(offset) {
                offset -= 1;
                while !self.text.is_char_boundary(offset) {
                    offset -= 1;
                }
                if !clip {
                    log::error!("point {:?} is within character in chunk {:?}", point, self.text);
                }
            }
        }
        offset
    }

    #[inline(always)]
    pub(crate) fn unclipped_point_utf16_to_point(&self, point: Unclipped<PointUtf16>) -> Point {
        let max_point = self.lines();
        if point.0.row > max_point.row {
            return max_point;
        }

        let row_offset_range = self.offset_range_for_row(point.0.row);
        let line = self.slice(row_offset_range);
        if point.0.column == 0 {
            Point::new(point.0.row, 0)
        } else if point.0.column >= line.len_utf16().0 as u32 {
            Point::new(point.0.row, line.len() as u32)
        } else {
            let mut column = line.offset_utf16_to_offset(OffsetUtf16(point.0.column as usize));
            while !line.text.is_char_boundary(column) {
                column -= 1;
            }
            Point::new(point.0.row, column as u32)
        }
    }

    #[inline(always)]
    pub(crate) fn clip_point(&self, point: Point, bias: Bias) -> Point {
        let max_point = self.lines();
        if point.row > max_point.row {
            return max_point;
        }

        let line = self.slice(self.offset_range_for_row(point.row));
        if point.column == 0 {
            point
        } else if point.column >= line.len() as u32 {
            Point::new(point.row, line.len() as u32)
        } else {
            let mut column = point.column as usize;
            let bytes = line.text.as_bytes();
            if bytes[column - 1] < 128 && bytes[column] < 128 {
                return Point::new(point.row, column as u32);
            }

            let mut grapheme_cursor = GraphemeCursor::new(column, bytes.len(), true);
            loop {
                if line.is_char_boundary(column) && grapheme_cursor.is_boundary(line.text, 0).unwrap_or(false) {
                    break;
                }

                match bias {
                    Bias::Left => column -= 1,
                    Bias::Right => column += 1,
                }
                grapheme_cursor.set_cursor(column);
            }
            Point::new(point.row, column as u32)
        }
    }

    #[inline(always)]
    pub(crate) fn clip_point_utf16(&self, point: Unclipped<PointUtf16>, bias: Bias) -> PointUtf16 {
        let max_point = self.lines();
        if point.0.row > max_point.row {
            PointUtf16::new(max_point.row, self.last_line_len_utf16())
        } else {
            let line = self.slice(self.offset_range_for_row(point.0.row));
            let column = line.clip_offset_utf16(OffsetUtf16(point.0.column as usize), bias);
            PointUtf16::new(point.0.row, column.0 as u32)
        }
    }

    #[inline(always)]
    pub(crate) fn clip_offset_utf16(&self, target: OffsetUtf16, bias: Bias) -> OffsetUtf16 {
        if target == OffsetUtf16::default() {
            OffsetUtf16::default()
        } else if target >= self.len_utf16() {
            self.len_utf16()
        } else {
            let mut offset = self.offset_utf16_to_offset(target);
            while !self.text.is_char_boundary(offset) {
                if bias == Bias::Left {
                    offset -= 1;
                } else {
                    offset += 1;
                }
            }
            self.offset_to_offset_utf16(offset)
        }
    }

    #[inline(always)]
    fn offset_range_for_row(&self, row: u32) -> Range<usize> {
        let row_start = if row > 0 {
            let newlines = self.newlines;
            nth_set_bit(newlines, row as usize) + 1
        } else {
            0
        };
        let row_len = if row_start == MAX_BASE {
            0
        } else {
            cmp::min((self.newlines >> row_start).trailing_zeros(), (self.text.len() - row_start) as u32)
        };
        row_start..row_start + row_len as usize
    }
}

/// Finds the n-th bit that is set to 1.
#[inline(always)]
const fn nth_set_bit(v: u128, n: usize) -> usize {
    let low = v as u64;
    let high = (v >> 64) as u64;

    let low_count = low.count_ones() as usize;
    if n > low_count {
        64 + nth_set_bit_u64(high, (n - low_count) as u64) as usize
    } else {
        nth_set_bit_u64(low, n as u64) as usize
    }
}

#[cold]
#[inline(never)]
#[track_caller]
fn panic_char_boundary(text: &str, offset: usize) -> ! {
    assert!(offset <= text.len(), "byte index {} is out of bounds of `{:?}` (length: {})", offset, text, text.len());
    // find the character
    let char_start = text.floor_char_boundary(offset);
    // `char_start` must be less than len and a char boundary
    let ch = text
        .get(char_start..)
        .expect("char_start is a char boundary")
        .chars()
        .next()
        .expect("char_start is a char boundary");
    let char_range = char_start..char_start + ch.len_utf8();
    panic!("byte index {offset} is not a char boundary; it is inside {ch:?} (bytes {char_range:?})");
}

#[cold]
#[inline(never)]
fn log_err_char_boundary(text: &str, offset: usize) {
    if offset >= text.len() {
        log::error!("byte index {} is out of bounds of `{:?}` (length: {})", offset, text, text.len());
        return;
    }
    // find the character
    let char_start = text.floor_char_boundary(offset);
    // `char_start` must be less than len and a char boundary
    let ch = text
        .get(char_start..)
        .expect("char_start is a char boundary")
        .chars()
        .next()
        .expect("char_start is a char boundary");
    let char_range = char_start..char_start + ch.len_utf8();
    log::error!("byte index {offset} is not a char boundary; it is inside {ch:?} (bytes {char_range:?})");
}

#[expect(clippy::many_single_char_names, reason = "conventional math names")]
#[inline(always)]
const fn nth_set_bit_u64(v: u64, mut n: u64) -> u64 {
    let v = v.reverse_bits();
    let mut s: u64 = 64;

    // Parallel bit count intermediates
    let a = v - ((v >> 1) & (u64::MAX / 3));
    let b = (a & (u64::MAX / 5)) + ((a >> 2) & (u64::MAX / 5));
    let c = (b + (b >> 4)) & (u64::MAX / 0x11);
    let d = (c + (c >> 8)) & (u64::MAX / 0x101);

    // Branchless select
    let t = (d >> 32) + (d >> 48);
    s -= (t.wrapping_sub(n) & 256) >> 3;
    n -= t & (t.wrapping_sub(n) >> 8);

    let t = (d >> (s - 16)) & 0xff;
    s -= (t.wrapping_sub(n) & 256) >> 4;
    n -= t & (t.wrapping_sub(n) >> 8);

    let t = (c >> (s - 8)) & 0xf;
    s -= (t.wrapping_sub(n) & 256) >> 5;
    n -= t & (t.wrapping_sub(n) >> 8);

    let t = (b >> (s - 4)) & 0x7;
    s -= (t.wrapping_sub(n) & 256) >> 6;
    n -= t & (t.wrapping_sub(n) >> 8);

    let t = (a >> (s - 2)) & 0x3;
    s -= (t.wrapping_sub(n) & 256) >> 7;
    n -= t & (t.wrapping_sub(n) >> 8);

    let t = (v >> (s - 1)) & 0x1;
    s -= (t.wrapping_sub(n) & 256) >> 8;

    65 - s - 1
}

#[inline]
const fn is_utf8_char_boundary(byte: u8) -> bool {
    // This is bit magic equivalent to: b < 128 || b >= 192
    byte.cast_signed() >= -0x40
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_utf8_char_boundary_matches_str() {
        let text = "aé€😀";
        for (ix, &byte) in text.as_bytes().iter().enumerate() {
            assert_eq!(is_utf8_char_boundary(byte), text.is_char_boundary(ix), "byte {ix}");
        }
    }
}
