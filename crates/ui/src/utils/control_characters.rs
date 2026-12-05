//! Rendering of control characters that would otherwise be invisible.

use std::borrow::Cow;

/// The symbol ed has always used for line feeds in single-line labels, so `\n` keeps rendering
/// the way it used to.
const LINE_FEED_SYMBOL: char = '⏎';

/// The Unicode "Control Pictures" block holds one stand-in per C0 control in code point order, so
/// the stand-in is `U+2400 + <its code point>`.
const CONTROL_PICTURES_START: u32 = 0x2400;

/// The stand-in for `DEL` (`U+007F`), which sits outside the contiguous range
/// covered by [`CONTROL_PICTURES_START`].
const DELETE_SYMBOL: char = '␡';

/// C1 controls (`U+0080..=U+009F`) are deliberately left alone: they have no Control Pictures
/// equivalent to map onto.
const fn printable_substitute(character: char) -> Option<char> {
    match character {
        '\n' => Some(LINE_FEED_SYMBOL),
        '\x7f' => Some(DELETE_SYMBOL),
        character if character.is_ascii_control() => char::from_u32(CONTROL_PICTURES_START + character as u32),
        _ => None,
    }
}

/// File names may contain `\n`, `\r`, `\t`, which would break the layout. Stand-ins are single
/// characters, so character offsets are preserved (byte offsets are not).
pub(crate) fn replace_control_characters(text: &str) -> Cow<'_, str> {
    let Some(first_control_character) = text.find(|character: char| character.is_ascii_control()) else {
        return Cow::Borrowed(text);
    };

    let (printable_prefix, rest) = text.split_at(first_control_character);
    let mut replaced = String::with_capacity(text.len());
    replaced.push_str(printable_prefix);
    for character in rest.chars() {
        match printable_substitute(character) {
            Some(substitute) => replaced.push(substitute),
            None => replaced.push(character),
        }
    }

    Cow::Owned(replaced)
}

/// Stand-ins are wider in bytes, so offsets must be remapped or they'd split a character and panic,
/// even in release. Offsets must be on char boundaries; ones past the end clamp to the end.
pub(crate) fn replace_control_characters_remapping_offsets(text: &str, offsets: &mut [usize]) -> Option<String> {
    // Control characters are single bytes below 0x80, so scanning raw bytes
    // cannot mistake a UTF-8 continuation byte for one.
    if !text.bytes().any(|byte| byte.is_ascii_control()) {
        return None;
    }

    // Only entries on character boundaries are filled in, which is all callers may ask about.
    let mut moved = vec![0; text.len() + 1];
    let mut replaced = String::with_capacity(text.len());
    for (offset, character) in text.char_indices() {
        moved[offset] = replaced.len();
        match printable_substitute(character) {
            Some(substitute) => replaced.push(substitute),
            None => replaced.push(character),
        }
    }
    moved[text.len()] = replaced.len();

    for offset in offsets {
        *offset = moved.get(*offset).copied().unwrap_or(replaced.len());
    }

    Some(replaced)
}

#[cfg(test)]
mod tests {

    use super::replace_control_characters;
    use super::replace_control_characters_remapping_offsets;

    #[test]
    fn replace_control_characters_with_symbols() {
        assert_eq!(replace_control_characters("main.rs"), "main.rs");
        assert_eq!(replace_control_characters("two\nlines.rs"), "two⏎lines.rs");
        assert_eq!(replace_control_characters("tab\there.rs"), "tab␉here.rs");
    }

    #[test]
    fn replace_control_characters_remaps_offsets() {
        // The offset of "b" moves from 2 to 4, the stand-in being three bytes wide.
        let mut offsets = vec![0, 2];
        let replaced = replace_control_characters_remapping_offsets("a\tb", &mut offsets);
        assert_eq!(replaced.as_deref(), Some("a␉b"));
        assert_eq!(offsets, vec![0, 4]);
    }
}
