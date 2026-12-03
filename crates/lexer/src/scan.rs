//! Scanners for tokens that literals and word tables cannot describe. A
//! grammar names one with `scan = "<name>"`.

pub(crate) type ScanFn = fn(&[u8], usize) -> Option<usize>;

pub(crate) struct Scanner {
    /// Returns the end of the token starting at the given offset, if there is one.
    pub(crate) scan: ScanFn,
    /// Whether a token can start with this byte.
    pub(crate) starts: fn(u8) -> bool,
}

pub(crate) fn scanner(name: &str) -> Option<Scanner> {
    Some(match name {
        "number" => Scanner { scan: |source, start| Some(number(source, start)), starts: |byte| byte.is_ascii_digit() },
        "escape" => Scanner { scan: |source, start| Some(escape(source, start)), starts: |byte| byte == b'\\' },
        "double_quoted" => Scanner { scan: double_quoted, starts: |byte| byte == b'"' },
        "js_regex" => Scanner { scan: js_regex, starts: |byte| byte == b'/' },
        "jsx_start" => Scanner { scan: jsx_start, starts: |byte| byte == b'<' },
        "md_strong" => {
            Scanner { scan: |source, start| md_span(source, start, 2), starts: |byte| matches!(byte, b'*' | b'_') }
        }
        "md_emphasis" => {
            Scanner { scan: |source, start| md_span(source, start, 1), starts: |byte| matches!(byte, b'*' | b'_') }
        }
        "md_strike" => Scanner { scan: |source, start| md_span(source, start, 2), starts: |byte| byte == b'~' },
        "md_code" => Scanner { scan: md_code, starts: |byte| byte == b'`' },
        "yaml_block_scalar" => Scanner { scan: yaml_block_scalar, starts: |byte| matches!(byte, b'|' | b'>') },
        "sh_comment" => Scanner { scan: sh_comment, starts: |byte| byte == b'#' },
        "sh_heredoc" => Scanner { scan: |source, start| heredoc(source, start, false), starts: |byte| byte == b'<' },
        "rb_heredoc" => Scanner { scan: |source, start| heredoc(source, start, true), starts: |byte| byte == b'<' },
        "rust_raw_string" => Scanner { scan: rust_raw_string, starts: |byte| matches!(byte, b'b' | b'c' | b'r') },
        "rust_char" => Scanner { scan: rust_char, starts: |byte| matches!(byte, b'b' | b'\'') },
        "rust_lifetime" => Scanner { scan: rust_lifetime, starts: |byte| byte == b'\'' },
        "log_timestamp" => Scanner { scan: log_timestamp, starts: |byte| byte.is_ascii_digit() },
        _ => return None,
    })
}

pub(crate) const fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

/// The end of the identifier whose first byte is at `start`.
fn ident_end(source: &[u8], start: usize) -> usize {
    let rest = &source[start + 1..];
    start + 1 + rest.iter().position(|&byte| !is_ident_start(byte) && !byte.is_ascii_digit()).unwrap_or(rest.len())
}

const fn char_len(first_byte: u8) -> usize {
    match first_byte {
        0..0xC0 => 1,
        0xC0..0xE0 => 2,
        0xE0..0xF0 => 3,
        _ => 4,
    }
}

/// Digits with `_`, a radix prefix, a fraction, an exponent and a letter
/// suffix: `1_000`, `0x1F`, `1.5e-3`, `2u8`. A `.` counts only before a
/// digit, so `1..2` and `1.max(2)` end at the `1`.
fn number(source: &[u8], start: usize) -> usize {
    let digit_at = |at: usize| source.get(at).is_some_and(u8::is_ascii_digit);
    // Whether everything so far is a plain decimal, which an exponent can follow.
    let mut decimal = true;
    let mut exponent = None;
    let mut end = start + 1;
    while let Some(&byte) = source.get(end) {
        match byte {
            b'0'..=b'9' | b'_' => {}
            b'e' | b'E' if decimal => {
                exponent = Some(end);
                decimal = false;
            }
            _ if byte.is_ascii_alphabetic() => decimal = false,
            b'.' if decimal && digit_at(end + 1) => {}
            b'+' | b'-' if exponent == Some(end - 1) && digit_at(end + 1) => {}
            _ => break,
        }
        end += 1;
    }
    end
}

/// Whether `count` digits start at `at`.
fn digits_at(source: &[u8], at: usize, count: usize) -> bool {
    source.get(at..at + count).is_some_and(|digits| digits.iter().all(u8::is_ascii_digit))
}

/// A log line's date, time or both: `2026-12-02T22:42:00.123+08:00`,
/// `2026/12/02 22:42:00,123`, `2026-12-02`, `22:42:00Z`, `22:42:00 +0800`.
fn log_timestamp(source: &[u8], start: usize) -> Option<usize> {
    let separator = source.get(start + 4).copied().filter(|byte| matches!(byte, b'-' | b'/'));
    let date_end = (separator.is_some()
        && digits_at(source, start, 4)
        && digits_at(source, start + 5, 2)
        && source.get(start + 7).copied() == separator
        && digits_at(source, start + 8, 2))
    .then_some(start + 10);
    let time_start = match date_end {
        Some(end) if matches!(source.get(end), Some(b'T' | b' ')) => end + 1,
        Some(end) => return Some(end),
        None => start,
    };
    let is_time = digits_at(source, time_start, 2)
        && source.get(time_start + 2) == Some(&b':')
        && digits_at(source, time_start + 3, 2)
        && source.get(time_start + 5) == Some(&b':')
        && digits_at(source, time_start + 6, 2);
    if !is_time {
        return date_end;
    }
    let mut end = time_start + 8;
    if matches!(source.get(end), Some(b'.' | b',')) && digits_at(source, end + 1, 1) {
        end += 1 + source[end + 1..].iter().take_while(|byte| byte.is_ascii_digit()).count();
    }
    // A zone: `Z`, `+08`, `+0800`, `+08:00`, or ` +0800` after a space.
    let sign = end + usize::from(source.get(end) == Some(&b' ') && digits_at(source, end + 2, 4));
    if source.get(end) == Some(&b'Z') {
        end += 1;
    } else if matches!(source.get(sign), Some(b'+' | b'-')) && digits_at(source, sign + 1, 2) {
        end = sign + 3;
        end += usize::from(source.get(end) == Some(&b':') && digits_at(source, end + 1, 2));
        end += if digits_at(source, end, 2) { 2 } else { 0 };
    }
    Some(end)
}

/// A backslash escape: `\n`, `\x41`, `\u{1F600}`, `\u00e9`.
fn escape(source: &[u8], start: usize) -> usize {
    let hex_run = |from: usize, max: usize| {
        from + source[from..].iter().take(max).take_while(|byte| byte.is_ascii_hexdigit()).count()
    };
    match source.get(start + 1) {
        None => start + 1,
        Some(b'x') => hex_run(start + 2, 2),
        Some(b'u') if source.get(start + 2) == Some(&b'{') => {
            let end = hex_run(start + 3, 6);
            if source.get(end) == Some(&b'}') { end + 1 } else { end }
        }
        Some(b'u') => hex_run(start + 2, 4),
        Some(&byte) => (start + 1 + char_len(byte)).min(source.len()),
    }
}

/// A whole `"…"` string with backslash escapes, closed on its line.
fn double_quoted(source: &[u8], start: usize) -> Option<usize> {
    let mut at = start + 1;
    loop {
        match *source.get(at)? {
            b'"' => return Some(at + 1),
            b'\n' => return None,
            b'\\' => at += 2,
            _ => at += 1,
        }
    }
}

/// Words a JavaScript regex, not a division, can follow.
const BEFORE_REGEX: [&[u8]; 12] =
    [b"return", b"typeof", b"instanceof", b"in", b"of", b"new", b"delete", b"void", b"throw", b"case", b"do", b"else"];

/// Whether JavaScript source ends with a value (a name, a number, a closing
/// bracket or a string), after which `/` divides and `<` compares.
fn js_value_before(before: &[u8]) -> bool {
    let before = &before[..before.len() - before.iter().rev().take_while(|byte| byte.is_ascii_whitespace()).count()];
    let is_word = |byte: u8| is_ident_start(byte) || byte.is_ascii_digit() || byte == b'$';
    match before.last() {
        // `<` so that a JSX closing tag is not a regex.
        Some(b')' | b']' | b'}' | b'"' | b'\'' | b'`' | b'<') => true,
        Some(&byte) if is_word(byte) => {
            let word = &before[before.len() - before.iter().rev().take_while(|&&byte| is_word(byte)).count()..];
            !BEFORE_REGEX.contains(&word)
        }
        _ => false,
    }
}

/// A JavaScript regex literal with its flags, closed on its line. A `/` after
/// a value is a division.
fn js_regex(source: &[u8], start: usize) -> Option<usize> {
    if js_value_before(&source[..start]) {
        return None;
    }
    let mut in_class = false;
    let mut at = start + 1;
    loop {
        match *source.get(at)? {
            b'\n' => return None,
            b'\\' => at += 1,
            b'[' => in_class = true,
            b']' => in_class = false,
            b'/' if !in_class => break,
            _ => {}
        }
        at += 1;
    }
    Some(ident_end(source, at))
}

/// The `<` that opens a JSX tag: not after a value, and before a tag name or
/// `>`. `<T,>` and `<T extends U>` are type parameters.
fn jsx_start(source: &[u8], start: usize) -> Option<usize> {
    let next = *source.get(start + 1)?;
    if next != b'>' {
        if !is_ident_start(next) {
            return None;
        }
        let after = &source[ident_end(source, start + 1)..];
        let after = &after[after.iter().take_while(|byte| **byte == b' ').count()..];
        if after.starts_with(b",") || after.starts_with(b"extends ") {
            return None;
        }
    }
    (!js_value_before(&source[..start])).then_some(start + 1)
}

/// The first `needle`, which is lower case, in `source` from `from` on, in any ASCII case.
pub(crate) fn find_ignore_case(source: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    let first = [needle[0], needle[0].to_ascii_uppercase()];
    let mut at = from;
    loop {
        at += source.get(at..)?.iter().position(|byte| first.contains(byte))?;
        if source.get(at..at + needle.len()).is_some_and(|found| found.eq_ignore_ascii_case(needle)) {
            return Some(at);
        }
        at += 1;
    }
}

pub(crate) struct Fence<'a> {
    /// The first word after the opening fence.
    pub(crate) name: &'a str,
    pub(crate) content: std::ops::Range<usize>,
    /// The closing fence line without its indent, empty if the fence is unclosed.
    pub(crate) close: std::ops::Range<usize>,
}

/// The parts of a Markdown code fence whose opening line is `source[open..line_end]`
/// and starts with three or more `` ` `` or `~`. It closes at a line that has
/// only as many of them or more.
pub(crate) fn fence(source: &[u8], open: usize, line_end: usize) -> Fence<'_> {
    let mark = source[open];
    let run = |from: usize| source[from..].iter().take_while(|byte| **byte == mark).count();
    let len = run(open);
    let info = source[open + len..line_end].trim_ascii();
    let name = info.split(|byte| byte.is_ascii_whitespace() || matches!(byte, b',' | b'{' | b'}')).next();
    let name = std::str::from_utf8(name.unwrap_or_default()).unwrap_or_default();
    let content_start = (line_end + 1).min(source.len());
    let mut line_start = content_start;
    while line_start < source.len() {
        let line_len = source[line_start..].iter().position(|byte| *byte == b'\n');
        let next_line = line_len.map_or(source.len(), |line_len| line_start + line_len + 1);
        let line = &source[line_start..line_len.map_or(source.len(), |line_len| line_start + line_len)];
        let indent = line.iter().take_while(|byte| matches!(byte, b' ' | b'\t')).count();
        let close_len = run(line_start + indent).min(line.len() - indent);
        if close_len >= len && line[indent + close_len..].trim_ascii().is_empty() {
            let close = line_start + indent..line_start + line.len();
            return Fence { name, content: content_start..line_start, close };
        }
        line_start = next_line;
    }
    Fence { name, content: content_start..source.len(), close: source.len()..source.len() }
}

fn line_end(source: &[u8], from: usize) -> usize {
    from + source[from..].iter().position(|byte| *byte == b'\n').unwrap_or(source.len() - from)
}

/// Markdown emphasis: a run of exactly `len` marks, text that neither starts
/// nor ends with a space, and the same run again on the same line. `_` does
/// not open inside a word.
fn md_span(source: &[u8], start: usize, len: usize) -> Option<usize> {
    let mark = source[start];
    let run = |from: usize| source[from..].iter().take_while(|byte| **byte == mark).count();
    let inside_word = mark == b'_' && start > 0 && source[start - 1].is_ascii_alphanumeric();
    if run(start) != len || inside_word || (start > 0 && source[start - 1] == mark) {
        return None;
    }
    let text = start + len;
    if source.get(text).is_none_or(u8::is_ascii_whitespace) {
        return None;
    }
    let mut at = text + 1;
    while at < source.len() && source[at] != b'\n' {
        // An escape does not reach past its line.
        if source[at] == b'\\' && source.get(at + 1) != Some(&b'\n') {
            at += 2;
        } else if source[at] == mark {
            let closing = run(at);
            if closing == len && !source[at - 1].is_ascii_whitespace() {
                return Some(at + len);
            }
            at += closing;
        } else {
            at += 1;
        }
    }
    None
}

/// A Markdown code span: a run of backticks up to the next run of the same length in the paragraph.
fn md_code(source: &[u8], start: usize) -> Option<usize> {
    let run = |from: usize| source[from..].iter().take_while(|byte| **byte == b'`').count();
    let len = run(start);
    let mut at = start + len;
    loop {
        at += source[at..].iter().position(|byte| matches!(byte, b'`' | b'\n'))?;
        if source[at] == b'\n' {
            // A blank line ends the paragraph.
            if source.get(at + 1).is_none_or(|byte| *byte == b'\n') {
                return None;
            }
            at += 1;
            continue;
        }
        let closing = run(at);
        if closing == len {
            return Some(at + len);
        }
        at += closing;
    }
}

/// A YAML block scalar: `|` or `>` ending its line, and the following lines
/// that are blank or indented more than the key it belongs to.
fn yaml_block_scalar(source: &[u8], start: usize) -> Option<usize> {
    // Most `|` and `>` are not headers: give up at the first byte that says so.
    let mut header_end = start + 1;
    while let Some(&byte) = source.get(header_end).filter(|byte| **byte != b'\n') {
        if byte == b'#' {
            header_end = line_end(source, header_end);
            break;
        }
        if !(matches!(byte, b'+' | b'-' | b' ' | b'\r') || byte.is_ascii_digit()) {
            return None;
        }
        header_end += 1;
    }
    let indent_of = |line: &[u8]| line.iter().take_while(|byte| **byte == b' ').count();
    let line_start = source[..start].iter().rposition(|byte| *byte == b'\n').map_or(0, |newline| newline + 1);
    // The `- ` of a list item indents its key.
    let line = &source[line_start..start];
    let dashed = |at: usize| line[at] == b'-' && line.get(at + 1) == Some(&b' ');
    let indent = (0..line.len()).take_while(|at| line[*at] == b' ' || dashed(*at)).count();
    let mut end = header_end;
    while end < source.len() {
        let next_end = line_end(source, end + 1);
        let line = &source[end + 1..next_end];
        if !line.trim_ascii().is_empty() && indent_of(line) <= indent {
            break;
        }
        end = next_end;
    }
    Some(end)
}

/// A shell comment: `#` at the start of a word, to the end of the line.
fn sh_comment(source: &[u8], start: usize) -> Option<usize> {
    let starts_word = start == 0
        || source[start - 1].is_ascii_whitespace()
        || matches!(source[start - 1], b';' | b'(' | b')' | b'|' | b'&');
    starts_word.then(|| line_end(source, start))
}

/// A here-document: from `<<` to the line that is only its delimiter. The
/// rest of the line `<<` is on is part of it. Ruby's (`<<~NAME`, `<<-NAME`,
/// `<<NAME` in upper case) strips any indent and takes no space, as `a << b` appends.
fn heredoc(source: &[u8], start: usize, ruby: bool) -> Option<usize> {
    let marks: &[u8] = if ruby { b"-~" } else { b"-" };
    let mut at =
        start + source[start..].strip_prefix(b"<<")?.iter().take_while(|byte| marks.contains(byte)).count() + 2;
    let strips_indent = at > start + 2;
    let skipped: &[u8] = if ruby { b"\"'" } else { b" \"'\\" };
    at += source[at..].iter().take_while(|byte| skipped.contains(byte)).count();
    let word_end = at + source[at..].iter().take_while(|&&byte| is_ident_start(byte) || byte.is_ascii_digit()).count();
    let delimiter = &source[at..word_end];
    // A digit would make `1 << 2` a here-document.
    if !delimiter.first().is_some_and(|byte| is_ident_start(*byte))
        || ruby && !strips_indent && !delimiter[0].is_ascii_uppercase()
    {
        return None;
    }
    let mut end = line_end(source, word_end);
    while end < source.len() {
        let next_end = line_end(source, end + 1);
        let mut line = &source[end + 1..next_end];
        if strips_indent {
            line = &line[line.iter().take_while(|byte| matches!(byte, b'\t' | b' ')).count()..];
        }
        end = next_end;
        if line == delimiter {
            break;
        }
    }
    Some(end)
}

/// `r"…"`, `r#"…"#`, with an optional `b` or `c` prefix. An unterminated one
/// runs to the end.
fn rust_raw_string(source: &[u8], start: usize) -> Option<usize> {
    let mut at = start + usize::from(matches!(source[start], b'b' | b'c'));
    if source.get(at) != Some(&b'r') {
        return None;
    }
    at += 1;
    let hashes = source[at..].iter().take_while(|&&byte| byte == b'#').count();
    at += hashes;
    if source.get(at) != Some(&b'"') {
        return None;
    }
    at += 1;
    loop {
        let Some(quote) = source[at..].iter().position(|&byte| byte == b'"') else {
            return Some(source.len());
        };
        at += quote + 1;
        let closing = &source[at..];
        if closing.len() >= hashes && closing[..hashes].iter().all(|&byte| byte == b'#') {
            return Some(at + hashes);
        }
    }
}

/// `'a'`, `'\n'`, `b'a'`: one character or escape between quotes, which is
/// what tells a character from a lifetime.
fn rust_char(source: &[u8], start: usize) -> Option<usize> {
    let open = start + usize::from(source[start] == b'b');
    if source.get(open) != Some(&b'\'') {
        return None;
    }
    let close = match *source.get(open + 1)? {
        b'\'' | b'\n' => return None,
        b'\\' => escape(source, open + 1),
        byte => open + 1 + char_len(byte),
    };
    (source.get(close) == Some(&b'\'')).then_some(close + 1)
}

fn rust_lifetime(source: &[u8], start: usize) -> Option<usize> {
    source.get(start + 1).is_some_and(|&byte| is_ident_start(byte)).then(|| ident_end(source, start + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan<'a>(name: &str, source: &'a str) -> Option<&'a str> {
        let scanner = scanner(name).unwrap();
        assert!((scanner.starts)(source.as_bytes()[0]), "{name} cannot start {source:?}");
        (scanner.scan)(source.as_bytes(), 0).map(|end| &source[..end])
    }

    #[test]
    fn scanner_is_looked_up_by_name() {
        assert!(scanner("number").is_some());
        assert!(scanner("nope").is_none());
    }

    #[test]
    fn log_timestamps() {
        for (source, timestamp) in [
            ("2026-12-02T22:42:00+08:00 INFO", "2026-12-02T22:42:00+08:00"),
            ("2026-12-02 22:42:00,123 x", "2026-12-02 22:42:00,123"),
            ("2026/12/02 22:42:00.5Z x", "2026/12/02 22:42:00.5Z"),
            ("2026-12-02 x", "2026-12-02"),
            ("2026-12-02", "2026-12-02"),
            ("22:42:00 sshd", "22:42:00"),
            ("22:42:00 +0800] x", "22:42:00 +0800"),
            ("22:42:00-0500", "22:42:00-0500"),
            ("22:42:00+08 x", "22:42:00+08"),
            ("22:42:00. x", "22:42:00"),
            ("22:42:00 -12 x", "22:42:00"),
        ] {
            assert_eq!(scan("log_timestamp", source), Some(timestamp), "{source}");
        }
        for source in ["2026", "2026-12", "2026-12/02", "22:42", "1:02:03", "2026-1-02"] {
            assert_eq!(scan("log_timestamp", source), None, "{source}");
        }
        assert!(digits_at(b"a12", 1, 2) && !digits_at(b"a12", 1, 3) && !digits_at(b"a1b", 1, 2));
    }

    #[test]
    fn identifiers() {
        assert!(is_ident_start(b'_') && is_ident_start(b'a') && is_ident_start("é".as_bytes()[0]));
        assert!(!is_ident_start(b'1') && !is_ident_start(b'-'));
        assert_eq!(ident_end(b"a1_b.c", 0), 4);
        assert_eq!(ident_end("né e".as_bytes(), 0), 3);
        assert_eq!(ident_end(b"x", 0), 1);
    }

    #[test]
    fn char_len_follows_utf8() {
        for char in ['a', 'é', '€', '😀'] {
            assert_eq!(char_len(char.to_string().as_bytes()[0]), char.len_utf8());
        }
    }

    #[test]
    fn numbers() {
        for (source, number) in [
            ("1_000;", "1_000"),
            ("0x1F + 1", "0x1F"),
            ("0.0,", "0.0"),
            ("1e-3,", "1e-3"),
            ("1.5E+10f32)", "1.5E+10f32"),
            ("1..2", "1"),
            ("1.max(2)", "1"),
            ("2u8-1", "2u8"),
            ("1usize-1", "1usize"),
            ("0x1e-3", "0x1e"),
            ("7", "7"),
        ] {
            assert_eq!(scan("number", source), Some(number));
        }
    }

    #[test]
    fn escapes() {
        for (source, escape) in [
            (r"\n rest", r"\n"),
            (r"\x41B", r"\x41"),
            (r"\u{1F600}!", r"\u{1F600}"),
            (r"\u00e9x", r"\u00e9"),
            (r"\u{12", r"\u{12"),
            ("\\é.", "\\é"),
            ("\\", "\\"),
        ] {
            assert_eq!(scan("escape", source), Some(escape));
        }
    }

    #[test]
    fn double_quoted_strings() {
        assert_eq!(scan("double_quoted", r#""a\"b": 1"#), Some(r#""a\"b""#));
        assert_eq!(scan("double_quoted", r#""" x"#), Some(r#""""#));
        assert_eq!(scan("double_quoted", "\"open\n\""), None);
        assert_eq!(scan("double_quoted", "\"open"), None);
        assert_eq!(scan("double_quoted", "\"open\\"), None);
    }

    #[test]
    fn js_regexes() {
        let regex = |source: &'static str| {
            let start = source.find('/').unwrap();
            js_regex(source.as_bytes(), start).map(|end| &source[start..end])
        };
        assert_eq!(regex(r"x = /a\/[/\]]b/gi;"), Some(r"/a\/[/\]]b/gi"));
        assert_eq!(regex("/^a$/.test(x)"), Some("/^a$/"));
        assert_eq!(regex("f(/a/, 1)"), Some("/a/"));
        assert_eq!(regex("return /a/"), Some("/a/"));
        assert_eq!(regex("x =\n  /a/u"), Some("/a/u"));
        // After a value it divides.
        for source in ["a / b / c", "f(x) / 2 / y", "a[0] /2/ 1", "1 / 2 / 3", "$x / y / z", "returned / a / b"] {
            assert_eq!(regex(source), None, "{source}");
        }
        assert_eq!(regex("<p></p><p></p>"), None);
        assert_eq!(regex("x = /open"), None);
        assert_eq!(regex("x = /open\n/"), None);
    }

    #[test]
    fn jsx_starts() {
        let starts = |source: &str| jsx_start(source.as_bytes(), source.find('<').unwrap()).is_some();
        assert!(starts("return <div>"));
        assert!(starts("= <></>"));
        assert!(starts("=> <Foo.Bar a={1} />"));
        assert!(starts("(<p>"));
        // A comparison, type arguments and type parameters.
        assert!(!starts("a < b"));
        assert!(!starts("f<T>(x)"));
        assert!(!starts("= <T,>(x: T) => x"));
        assert!(!starts("= <T extends U>(x: T) => x"));
        assert!(!starts("= < 1"));
    }

    #[test]
    fn finds_ignoring_case() {
        assert_eq!(find_ignore_case(b"a </SCRIPT> </script>", 0, b"</script"), Some(2));
        assert_eq!(find_ignore_case(b"a </SCRIPT> </script>", 3, b"</script"), Some(12));
        assert_eq!(find_ignore_case(b"a </scrip", 0, b"</script"), None);
        assert_eq!(find_ignore_case(b"", 0, b"<"), None);
    }

    #[test]
    fn fences() {
        let parts = |source: &'static str| {
            let line_end = source.find('\n').unwrap_or(source.len());
            let fence = fence(source.as_bytes(), 0, line_end);
            (fence.name, &source[fence.content], &source[fence.close])
        };
        assert_eq!(parts("```rust\nlet a;\n```\nx"), ("rust", "let a;\n", "```"));
        assert_eq!(parts("~~~ py {x}\n```\n  ~~~~  \nx"), ("py", "```\n", "~~~~  "));
        // A shorter run or one with text after it does not close; an unclosed fence runs to the end.
        assert_eq!(parts("````\n```\n```` x\n"), ("", "```\n```` x\n", ""));
        assert_eq!(parts("```c"), ("c", "", ""));
    }

    #[test]
    fn markdown_spans() {
        assert_eq!(scan("md_strong", "**a b** c"), Some("**a b**"));
        assert_eq!(scan("md_emphasis", "*a* b*"), Some("*a*"));
        assert_eq!(scan("md_emphasis", "_a_"), Some("_a_"));
        assert_eq!(scan("md_strike", "~~a~~"), Some("~~a~~"));
        // A list marker, an operator, an unclosed run, another length and a line break.
        assert_eq!(scan("md_emphasis", "* a *"), None);
        assert_eq!(scan("md_emphasis", "*a"), None);
        assert_eq!(scan("md_emphasis", "**a**"), None);
        assert_eq!(scan("md_strong", "**a\n**"), None);
        assert_eq!(scan("md_emphasis", "*a \\* b*"), Some("*a \\* b*"));
        assert_eq!(md_span(b"a_b_", 1, 1), None);
        // The search for the closing run stops at the line's end, also after a backslash.
        assert_eq!(scan("md_emphasis", "*a\nb*"), None);
        assert_eq!(scan("md_emphasis", "*a\\\n*"), None);
        assert_eq!(scan("md_emphasis", "*a\\"), None);
        assert_eq!(scan("md_emphasis", "*a* *b*\n*c*"), Some("*a*"));
        assert_eq!(scan("md_code", "`a` b"), Some("`a`"));
        assert_eq!(scan("md_code", "``a ` b`` c"), Some("``a ` b``"));
        assert_eq!(scan("md_code", "`a\nb`"), Some("`a\nb`"));
        assert_eq!(scan("md_code", "`a\n\nb`"), None);
        assert_eq!(scan("md_code", "`a"), None);
    }

    #[test]
    fn yaml_block_scalars() {
        let source = "a:\n  b: |-\n    x\n\n    y\n  c: 1";
        let start = source.find('|').unwrap();
        assert_eq!(
            yaml_block_scalar(source.as_bytes(), start).map(|end| &source[start..end]),
            Some("|-\n    x\n\n    y")
        );
        assert_eq!(scan("yaml_block_scalar", "> # c\n x\ny"), Some("> # c\n x"));
        assert_eq!(scan("yaml_block_scalar", "| x"), None);
        let item = "- a: |\n    x\n  b: 1";
        assert_eq!(yaml_block_scalar(item.as_bytes(), 5).map(|end| &item[5..end]), Some("|\n    x"));
        assert_eq!(scan("yaml_block_scalar", ">"), Some(">"));
        assert_eq!(scan("yaml_block_scalar", "| tee log # c\n x"), None);
        assert_eq!(scan("yaml_block_scalar", "|2+ \r\n x\ny"), Some("|2+ \r\n x"));
        assert_eq!(scan("yaml_block_scalar", "|# c"), Some("|# c"));
    }

    #[test]
    fn shell_comments_and_heredocs() {
        assert_eq!(scan("sh_comment", "# a\nb"), Some("# a"));
        assert_eq!(sh_comment(b"a #b", 2), Some(4));
        assert_eq!(sh_comment(b"$#", 1), None);
        assert_eq!(sh_comment(b"a#b", 1), None);
        assert_eq!(scan("sh_heredoc", "<<EOF | x\na\nEOF\nb"), Some("<<EOF | x\na\nEOF"));
        assert_eq!(scan("sh_heredoc", "<<-'E'\n\tE\nb"), Some("<<-'E'\n\tE"));
        assert_eq!(scan("sh_heredoc", "<<EOF\na"), Some("<<EOF\na"));
        assert_eq!(scan("sh_heredoc", "<< E\nE"), Some("<< E\nE"));
        assert_eq!(scan("sh_heredoc", "<< 1"), None);
        assert_eq!(scan("sh_heredoc", "<<<x"), None);
        assert_eq!(scan("sh_heredoc", "<a"), None);
        assert_eq!(scan("rb_heredoc", "<<~E\n  a\n  E\nb"), Some("<<~E\n  a\n  E"));
        assert_eq!(scan("rb_heredoc", "<<SQL\nSQL"), Some("<<SQL\nSQL"));
        assert_eq!(scan("rb_heredoc", "<< item"), None);
        assert_eq!(scan("rb_heredoc", "<<item"), None);
    }

    #[test]
    fn rust_raw_strings() {
        for (source, string) in [
            (r#"r"a\" b"#, r#"r"a\""#),
            (r##"r#"a "quoted" b"# c"##, r##"r#"a "quoted" b"#"##),
            (r###"br##"a"# b"## c"###, r###"br##"a"# b"##"###),
            (r#"cr"x" y"#, r#"cr"x""#),
            (r#"r#"open"#, r#"r#"open"#),
        ] {
            assert_eq!(scan("rust_raw_string", source), Some(string));
        }
        for source in ["r#type", "raw", "b\"x\"", "c"] {
            assert_eq!(scan("rust_raw_string", source), None);
        }
    }

    #[test]
    fn rust_chars_and_lifetimes() {
        for (source, char) in [
            ("'a' ", "'a'"),
            (r"'\n',", r"'\n'"),
            (r"'\'' ", r"'\''"),
            (r"'\u{1F600}'", r"'\u{1F600}'"),
            ("'é'", "'é'"),
            ("b'a';", "b'a'"),
        ] {
            assert_eq!(scan("rust_char", source), Some(char));
        }
        for source in ["'a, T>", "'static str", "''", "b = 1", "'\n'"] {
            assert_eq!(scan("rust_char", source), None);
        }
        assert_eq!(scan("rust_lifetime", "'a, T>"), Some("'a"));
        assert_eq!(scan("rust_lifetime", "'static str"), Some("'static"));
        assert_eq!(scan("rust_lifetime", "' '"), None);
    }
}
