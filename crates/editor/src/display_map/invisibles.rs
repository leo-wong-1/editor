// Highlight ASCII controls, Unicode whitespace, blank non-space chars, Format chars and invisible
// nonspacing marks; skip unassigned codepoints and emoji flag tags, highlight but keep U+200D.
use unicode_segmentation::GraphemeCursor;

pub(crate) const fn is_invisible(c: char) -> bool {
    if c <= '\u{1f}' {
        c != '\t' && c != '\n' && c != '\r'
    } else if c >= '\u{7f}' {
        c <= '\u{9f}' || (c.is_whitespace() && c != IDEOGRAPHIC_SPACE) || is_format_or_other_invisible_character(c)
    } else {
        false
    }
}

// Combining characters must stay in the string, so they get no replacement.
pub(crate) fn replacement(c: char) -> Option<char> {
    if c <= '\x1f' {
        C0_SYMBOLS.get(c as usize).copied()
    } else if c == '\x7f' {
        Some(DEL)
    } else if should_preserve_invisible_character(c) {
        None
    } else {
        Some(FIXED_WIDTH_SPACE)
    }
}

#[inline(always)]
const fn is_format_or_other_invisible_character(c: char) -> bool {
    match c {
        // Generated using: ucd-generate general-category --include Format --chars ucd-16.0.0
        '\u{ad}'
        | '\u{600}'..='\u{605}'
        | '\u{61c}'
        | '\u{6dd}'
        | '\u{70f}'
        | '\u{890}'..='\u{891}'
        | '\u{8e2}'
        | '\u{180e}'
        | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}'
        | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{206f}'
        | '\u{feff}'
        | '\u{fff9}'..='\u{fffb}'
        | '\u{110bd}'
        | '\u{110cd}'
        | '\u{13430}'..='\u{1343f}'
        | '\u{1bca0}'..='\u{1bca3}'
        | '\u{1d173}'..='\u{1d17a}'
        | '\u{e0001}'
        | '\u{e0020}'..='\u{e007f}'
        // Hand-made based on https://invisible-characters.com, excluding Cf.
        | '\u{034f}'
        | '\u{115f}'..='\u{1160}'
        | '\u{17b4}'..='\u{17b5}'
        | '\u{180b}'..='\u{180d}'
        | '\u{2800}'
        | '\u{3164}'
        | '\u{fe00}'..='\u{fe0d}'
        | '\u{ffa0}'
        | '\u{fffc}'
        | '\u{e0100}'..='\u{e01ef}' => true,
        _ => false,
    }
}

#[inline(always)]
const fn should_preserve_invisible_character(c: char) -> bool {
    matches!(c, '\u{034f}'
        | '\u{200d}'
        | '\u{17b4}'..='\u{17b5}'
        | '\u{180b}'..='\u{180d}'
        | '\u{e0061}'..='\u{e007a}'
        | '\u{e007f}')
}

pub(super) fn is_standalone_grapheme(text: &str, start: usize, end: usize) -> bool {
    let mut cursor = GraphemeCursor::new(start, text.len(), true);
    if cursor.is_boundary(text, 0) != Ok(true) {
        return false;
    }
    cursor.set_cursor(end);
    cursor.is_boundary(text, 0) == Ok(true)
}

const FIXED_WIDTH_SPACE: char = '\u{2007}';

// Not highlighted since it already renders wide; would need classifier state.
const IDEOGRAPHIC_SPACE: char = '\u{3000}';

const C0_SYMBOLS: &[char] = &[
    '␀', '␁', '␂', '␃', '␄', '␅', '␆', '␇', '␈', '␉', '␊', '␋', '␌', '␍', '␎', '␏', '␐', '␑', '␒', '␓', '␔', '␕', '␖',
    '␗', '␘', '␙', '␚', '␛', '␜', '␝', '␞', '␟',
];
const DEL: char = '␡';
