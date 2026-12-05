//! Port of Pele's `src/diagrams/usecase/lexer.ts`, on UTF-8 offsets: every tested character is
//! ASCII, so a non-ASCII byte fails as a UTF-16 unit would. Message positions are UTF-16.

use super::tokens::T;
use crate::error::Code;
use crate::error::Error;
use crate::error::push_u32;
use crate::text::label::trim;
use crate::util::chars::is_blank;
use crate::util::chars::is_digit;
use crate::util::chars::is_hex;
use crate::util::chars::is_letter;
use crate::util::chars::is_word;

/// A token: its type and its byte range in the source.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tok {
    /// End offset, exclusive.
    pub(crate) end: usize,
    /// Token type.
    pub(crate) kind: T,
    /// Start offset.
    pub(crate) start: usize,
}

/// The byte at `i`, or a value no test matches past the end, as `charCodeAt` gives `NaN`.
fn at(b: &[u8], i: usize) -> u32 {
    b.get(i).map_or(u32::MAX, |&c| u32::from(c))
}

/// Whether `word` is at `i`.
fn starts(b: &[u8], i: usize, word: &[u8]) -> bool {
    b.get(i..i + word.len()) == Some(word)
}

/// Mermaid's INCLUDE and EXTEND are the only keywords matched without regard to case.
fn starts_no_case(b: &[u8], i: usize, word: &[u8]) -> bool {
    word.iter().enumerate().all(|(k, &c)| at(b, i + k) | 32 == u32::from(c))
}

/// The length of each keyword.
const fn keyword_length(t: T) -> usize {
    match t {
        T::Usecase => 12,
        T::Actor | T::Style | T::Class | T::False => 5,
        T::SystemBoundary => 14,
        T::End | T::For => 3,
        T::Direction => 9,
        T::Note | T::Json | T::True => 4,
        T::ClassDef => 8,
        T::Include => 7,
        T::Extend => 6,
        // lint: expect(wildcard_match) only a few variants of `T` matter here
        _ => 2,
    }
}

/// The keyword that is a prefix of the text at `i`, tried in the order of Mermaid's token list.
fn keyword_at(b: &[u8], i: usize, c: u8) -> Option<T> {
    let found = |word: &[u8], t: T| starts(b, i, word).then_some(t);
    match c {
        b'a' => found(b"actor", T::Actor),
        b's' => found(b"systemBoundary", T::SystemBoundary).or_else(|| found(b"style", T::Style)),
        b'e' => found(b"end", T::End).or_else(|| starts_no_case(b, i, b"extend").then_some(T::Extend)),
        b'E' => starts_no_case(b, i, b"extend").then_some(T::Extend),
        b'd' => found(b"direction", T::Direction),
        b'T' => found(b"TD", T::Td).or_else(|| found(b"TB", T::Tb)),
        b'B' => found(b"BT", T::Bt),
        b'L' => found(b"LR", T::Lr),
        b'R' => found(b"RL", T::Rl),
        b'n' => found(b"note", T::Note),
        b'f' => found(b"for", T::For).or_else(|| found(b"false", T::False)),
        b'j' => found(b"json", T::Json),
        b'c' => found(b"classDef", T::ClassDef).or_else(|| found(b"class", T::Class)),
        b'i' | b'I' => starts_no_case(b, i, b"include").then_some(T::Include),
        b't' => found(b"true", T::True),
        b'u' => found(b"usecase-beta", T::Usecase),
        _ => None,
    }
}

/// The number of UTF-16 units before byte `offset` of `src`.
pub(crate) fn utf16(src: &str, offset: usize) -> usize {
    src.get(..offset).map_or_else(|| src.encode_utf16().count(), |head| head.encode_utf16().count())
}

/// Appends a count in decimal.
pub(crate) fn push_usize(out: &mut String, value: usize) {
    push_u32(out, u32::try_from(value).unwrap_or(u32::MAX));
}

/// The one-based line and UTF-16 column of byte `offset`. CR, LF, and CRLF each end a line.
pub(crate) fn line_column(src: &str, offset: usize) -> (u32, u32) {
    let b = src.as_bytes();
    let mut line: u32 = 1;
    let mut line_start = 0;
    let mut i = 0;
    while i < offset.min(b.len()) {
        let c = at(b, i);
        if c == 10 || c == 13 {
            if c == 13 && i + 1 < offset && at(b, i + 1) == 10 {
                i += 1;
            }
            line = line.saturating_add(1);
            line_start = i + 1;
        }
        i += 1;
    }
    let column = src.get(line_start..offset).map_or(0, |text| text.encode_utf16().count());
    (line, u32::try_from(column + 1).unwrap_or(u32::MAX))
}

/// A use case error at byte `offset`, with Pele's code and message.
#[cold]
pub(crate) fn error(src: &str, code: Code, message: String, offset: usize) -> Error {
    let (line, column) = line_column(src, offset);
    Error { code, column, line, message, snippet: String::new(), r#type: Some("usecase") }
}

/// The end of a quoted string that opens at `i`, or `None` when the line ends first.
fn string_end(b: &[u8], i: usize, quote: u32) -> Option<usize> {
    for k in i + 1..b.len() {
        let c = at(b, k);
        if c == quote {
            return Some(k + 1);
        }
        if c == 10 || c == 13 {
            return None;
        }
    }
    None
}

/// Whether a token may start at `i`: anything but a quote that opens no string.
fn starts_token(b: &[u8], i: usize) -> bool {
    let c = at(b, i);
    if c != 34 && c != 39 {
        return true;
    }
    (c == 34 && at(b, i + 1) == 96) || string_end(b, i, c).is_some()
}

/// Mermaid reports the first character no token starts with, and how many characters its lexer
/// skipped before one did.
#[cold]
fn lex_error(src: &str, offset: usize, length: usize) -> Error {
    let (line, column) = line_column(src, offset);
    let start = utf16(src, offset);
    let end = utf16(src, offset + length);
    let mut message = String::from("Error lexing usecase diagram: unexpected character: ->");
    if let Some(c) = src.get(offset..).and_then(|rest| rest.chars().next()) {
        message.push(c);
    }
    message.push_str("<- at offset: ");
    push_usize(&mut message, start);
    message.push_str(", skipped ");
    push_usize(&mut message, end - start);
    message.push_str(" characters. at line ");
    push_u32(&mut message, line);
    message.push_str(", column ");
    push_u32(&mut message, column);
    message.push_str(" [");
    push_usize(&mut message, start);
    message.push(',');
    push_usize(&mut message, end);
    message.push(')');
    error(src, Code::Syntax, message, offset)
}

/// An `accTitle:`/`accDescr:` line or an `accDescr { .. }` block at `i`, which holds `acc`, and
/// where it ends. A block with no closing brace sets `no_brace`, so later ones are not tried.
fn acc_token(src: &str, b: &[u8], i: usize, no_brace: &mut bool) -> Option<(T, usize)> {
    let descr = starts(b, i + 3, b"Descr");
    if !descr && !starts(b, i + 3, b"Title") {
        return None;
    }
    let mut j = i + 8;
    while is_blank(at(b, j)) {
        j += 1;
    }
    let next = at(b, j);
    if next == 58 {
        let mut end = j + 1;
        while end < b.len() && at(b, end) != 10 && at(b, end) != 13 {
            end += 1;
        }
        return Some((if descr { T::AccDescrLine } else { T::AccTitleLine }, end));
    }
    if next != 123 || !descr || *no_brace {
        return None;
    }
    let Some(close) = src.get(j + 1..).and_then(|rest| rest.find('}')) else {
        *no_brace = true;
        return None;
    };
    Some((T::AccDescrBlock, j + 1 + close + 1))
}

/// The offset of the `{` that opens the object of a `json <id> @ {` declaration at `i`.
fn json_declaration_brace(b: &[u8], i: usize) -> Option<usize> {
    if !starts(b, i, b"json") || !is_blank(at(b, i + 4)) {
        return None;
    }
    let mut j = i + 5;
    while is_blank(at(b, j)) {
        j += 1;
    }
    let id = j;
    while is_word(at(b, j)) {
        j += 1;
    }
    if j == id {
        return None;
    }
    while is_blank(at(b, j)) {
        j += 1;
    }
    if at(b, j) != 64 {
        return None;
    }
    j += 1;
    while is_blank(at(b, j)) {
        j += 1;
    }
    (at(b, j) == 123).then_some(j)
}

/// The offset of the `}` that closes the JSON object opening at `start`, skipping strings.
fn json_object_end(b: &[u8], start: usize) -> Option<usize> {
    let mut depth = 0_usize;
    let mut quoted = false;
    let mut escaped = false;
    for k in start..b.len() {
        let ch = at(b, k);
        if quoted {
            if escaped {
                escaped = false;
            } else if ch == 92 {
                escaped = true;
            } else if ch == 34 {
                quoted = false;
            }
        } else if ch == 34 {
            quoted = true;
        } else if ch == 123 {
            depth += 1;
        } else if ch == 125 {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(k);
            }
        }
    }
    None
}

/// The token of the word that starts at `i` with `c`, and where it ends.
fn word_token(b: &[u8], i: usize, c: u32) -> (T, usize) {
    let mut end = i + 1;
    while end < b.len() && is_word(at(b, end)) {
        end += 1;
    }
    let byte = b.get(i).copied().unwrap_or(0);
    if let Some(keyword) = keyword_at(b, i, byte) {
        // A keyword that is only the start of a longer word is an identifier.
        if keyword == T::Usecase || end - i == keyword_length(keyword) {
            return (keyword, i + keyword_length(keyword));
        }
        return (T::Identifier, end);
    }
    if (c == u32::from(b'o') || c == u32::from(b'x')) && at(b, i + 1) == 45 && at(b, i + 2) == 45 {
        return (if c == u32::from(b'o') { T::BackwardCircle } else { T::BackwardCross }, i + 3);
    }
    if is_digit(c) {
        // `1mg` is an identifier, and `1.5px` is a number because the identifier stops at the dot.
        let mut digits = i + 1;
        while is_digit(at(b, digits)) {
            digits += 1;
        }
        if at(b, digits) != 46 || !is_digit(at(b, digits + 1)) {
            return (T::Identifier, end);
        }
        let mut end = digits + 2;
        while is_digit(at(b, end)) {
            end += 1;
        }
        while is_letter(at(b, end)) {
            end += 1;
        }
        return (T::Number, end);
    }
    let mut kind = T::Identifier;
    while at(b, end) == 45 && is_word(at(b, end + 1)) {
        kind = T::CssIdentifier;
        end += 2;
        while is_word(at(b, end)) {
            end += 1;
        }
    }
    (kind, end)
}

/// As Mermaid's Chevrotain lexer: first match wins, keywords yield to longer identifiers.
/// Three `Eof` tokens end the list, for lookahead.
pub(crate) fn tokenize(src: &str) -> Result<Vec<Tok>, Error> {
    let b = src.as_bytes();
    let n = b.len();
    let mut out: Vec<Tok> = Vec::new();
    let push = |out: &mut Vec<Tok>, kind: T, start: usize, end: usize| {
        out.push(Tok { end, kind, start });
    };
    let mut i = 0;
    // Whether only blanks came before on this line, where comments and accessibility lines may
    // start.
    let mut line_start = true;
    let mut no_brace = false;

    while i < n {
        let c = at(b, i);
        if c == 32 || c == 9 {
            i += 1;
            continue;
        }
        let mut kind: Option<T> = None;
        let mut end = i + 1;
        let mut fresh = false;

        if is_word(c) {
            if c == u32::from(b'a') && line_start && starts(b, i, b"acc") {
                if let Some((token, token_end)) = acc_token(src, b, i, &mut no_brace) {
                    kind = Some(token);
                    end = token_end;
                }
            } else if c == u32::from(b'j')
                && let Some(j) = json_declaration_brace(b, i)
            {
                push(&mut out, T::JsonDeclarationStart, i, j);
                let close = json_object_end(b, j);
                i = close.map_or(n, |k| k + 1);
                push(&mut out, if close.is_some() { T::JsonObjectLiteral } else { T::UnclosedJsonObjectLiteral }, j, i);
                line_start = false;
                continue;
            }
            if kind.is_none() {
                let (token, token_end) = word_token(b, i, c);
                kind = Some(token);
                end = token_end;
            }
        } else if c == 10 {
            kind = Some(T::Newline);
            fresh = true;
        } else if c == 13 {
            kind = Some(T::Newline);
            fresh = true;
            if at(b, end) == 10 {
                end += 1;
            }
        } else if c == 34 && at(b, i + 1) == 96 {
            if let Some(close) = src.get(i + 2..).and_then(|rest| rest.find("`\"")) {
                kind = Some(T::MarkdownString);
                end = i + 2 + close + 2;
            } else {
                kind = Some(T::UnclosedMarkdownString);
                end = n;
            }
        } else if c == 34 || c == 39 {
            kind = Some(T::PlainString);
            let Some(close) = string_end(b, i, c) else {
                let mut resume = i + 1;
                while resume < n && !starts_token(b, resume) {
                    resume += 1;
                }
                return Err(lex_error(src, i, resume - i));
            };
            end = close;
        } else if c == 37 {
            if line_start && at(b, end) == 37 {
                kind = Some(T::Comment);
                while end < n && at(b, end) != 10 && at(b, end) != 13 {
                    end += 1;
                }
            } else {
                kind = Some(T::Percent);
            }
        } else if c == 45 && at(b, end) == 45 {
            while at(b, end) == 45 {
                end += 1;
            }
            let next = at(b, end);
            let two = end - i == 2;
            if two && next == 124 && at(b, end + 1) == 62 {
                kind = Some(T::Generalization);
                end += 2;
            } else if next == 62 {
                kind = Some(T::ForwardSolid);
                end += 1;
            } else if two && (next == u32::from(b'o') || next == u32::from(b'x')) {
                kind = Some(if next == u32::from(b'o') { T::ForwardCircle } else { T::ForwardCross });
                end += 1;
            } else {
                kind = Some(T::MarkerlessSolid);
            }
        } else if c == 45 {
            kind = Some(T::Dash);
        } else if c == 46 {
            let next = at(b, end);
            if next == 46 && at(b, end + 1) == 62 {
                kind = Some(T::DependencyArrow);
                end += 2;
            } else if is_digit(next) {
                kind = Some(T::Number);
                while is_digit(at(b, end)) {
                    end += 1;
                }
                while is_letter(at(b, end)) {
                    end += 1;
                }
            } else {
                kind = Some(T::Dot);
            }
        } else if c == 60 && at(b, end) == 60 {
            push(&mut out, T::StereotypeStart, i, i + 2);
            i += 2;
            if i >= n {
                break;
            }
            let line_end = (i..n).find(|&k| matches!(at(b, k), 10 | 13)).unwrap_or(n);
            let close = (i..line_end).find(|&k| at(b, k) == 62 && at(b, k + 1) == 62);
            if at(b, i) == 62 && at(b, i + 1) == 62 {
                kind = Some(T::StereotypeEnd);
                end = i + 2;
            } else if let Some(close) = close
                && !trim(src.get(i..close).unwrap_or("")).is_empty()
            {
                push(&mut out, T::StereotypeText, i, close);
                kind = Some(T::StereotypeEnd);
                i = close;
                end = close + 2;
            } else if line_end == i {
                let mut close = i;
                while close < n && (at(b, close) == 10 || at(b, close) == 13) {
                    close += 1;
                }
                return Err(lex_error(src, i, close - i));
            } else {
                kind = Some(T::UnclosedStereotypeText);
                end = line_end;
            }
        } else if c == 60 && at(b, end) == 45 && at(b, end + 1) == 45 {
            kind = Some(T::BackwardSolid);
            end += 2;
            while at(b, end) == 45 {
                end += 1;
            }
        } else if c == 60 {
            kind = Some(T::LabelPunctuation);
        } else if c == 58 {
            if at(b, end) == 58 && at(b, end + 1) == 58 {
                kind = Some(T::ClassSeparator);
                end += 2;
            } else {
                kind = Some(T::Colon);
            }
        } else if c == 64 {
            if at(b, end) == 123 {
                kind = Some(T::MetadataStart);
                end += 1;
            } else {
                kind = Some(T::At);
            }
        } else if c == 123 {
            kind = Some(T::LBrace);
        } else if c == 125 {
            kind = Some(T::RBrace);
        } else if c == 91 {
            kind = Some(T::LBracket);
        } else if c == 93 {
            kind = Some(T::RBracket);
        } else if c == 40 {
            kind = Some(T::LParen);
        } else if c == 41 {
            kind = Some(T::RParen);
        } else if c == 44 {
            kind = Some(T::Comma);
        } else if c == 35 {
            while is_hex(at(b, end)) {
                end += 1;
            }
            kind = Some(if end > i + 1 { T::HashColor } else { T::CssPunctuation });
        } else if c == 92 {
            if at(b, end) == 44 {
                kind = Some(T::CssEscapedComma);
                end += 1;
            } else {
                kind = Some(T::LabelPunctuation);
            }
        } else if c < 127 && c > 32 {
            kind = Some(if b"!#$&*+/=?^|~".contains(&b.get(i).copied().unwrap_or(0)) {
                T::CssPunctuation
            } else {
                T::LabelPunctuation
            });
        } else {
            kind = Some(T::LabelSymbol);
            while end < n {
                let ch = at(b, end);
                if (32..127).contains(&ch) || ch == 9 || ch == 10 || ch == 13 {
                    break;
                }
                end += 1;
            }
        }

        push(&mut out, kind.unwrap_or(T::LabelSymbol), i, end);
        i = end;
        line_start = fresh;
    }

    for _ in 0..3 {
        push(&mut out, T::Eof, n, n);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::T;
    use super::acc_token;
    use super::json_declaration_brace;
    use super::json_object_end;
    use super::word_token;

    #[test]
    fn acc_token_reads_lines_and_blocks() {
        let mut no_brace = false;
        let src = "accTitle : Hi\nx";
        assert_eq!(acc_token(src, src.as_bytes(), 0, &mut no_brace), Some((T::AccTitleLine, 13)));
        let src = "accDescr { a }";
        assert_eq!(acc_token(src, src.as_bytes(), 0, &mut no_brace), Some((T::AccDescrBlock, 14)));
        let src = "accTitle { a }";
        assert_eq!(acc_token(src, src.as_bytes(), 0, &mut no_brace), None);
        let src = "accDescr { a";
        assert_eq!(acc_token(src, src.as_bytes(), 0, &mut no_brace), None);
        assert!(no_brace);
        let src = "accDescr { a }";
        assert_eq!(acc_token(src, src.as_bytes(), 0, &mut no_brace), None);
    }

    #[test]
    fn json_declaration_brace_finds_the_object() {
        assert_eq!(json_declaration_brace(b"json a @ {}", 0), Some(9));
        assert_eq!(json_declaration_brace(b"json a@{}", 0), Some(7));
        assert_eq!(json_declaration_brace(b"json @ {}", 0), None);
        assert_eq!(json_declaration_brace(b"json a {}", 0), None);
        assert_eq!(json_declaration_brace(b"jsonx a @ {}", 0), None);
    }

    #[test]
    fn json_object_end_skips_strings_and_nesting() {
        assert_eq!(json_object_end(br#"{"a": {"b": "}\""}} x"#, 0), Some(18));
        assert_eq!(json_object_end(b"{ { }", 0), None);
    }

    #[test]
    fn word_token_classifies_words() {
        assert_eq!(word_token(b"actor x", 0, u32::from(b'a')), (T::Actor, 5));
        assert_eq!(word_token(b"actors", 0, u32::from(b'a')), (T::Identifier, 6));
        assert_eq!(word_token(b"o-- x", 0, u32::from(b'o')), (T::BackwardCircle, 3));
        assert_eq!(word_token(b"1.5px", 0, u32::from(b'1')), (T::Number, 5));
        assert_eq!(word_token(b"1mg", 0, u32::from(b'1')), (T::Identifier, 3));
        assert_eq!(word_token(b"a-b-c d", 0, u32::from(b'a')), (T::CssIdentifier, 5));
    }
}
