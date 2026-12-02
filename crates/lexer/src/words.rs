//! Classifies an identifier by word tables, its neighbours and its shape.

use rustc_hash::FxHashMap;

use crate::Previous;
use crate::scan::is_ident_start;

type Literals = Vec<(Box<[u8]>, u8)>;
pub(crate) type Table = FxHashMap<Box<[u8]>, u8>;

/// Words that have a capture only after one of some tokens, with whitespace
/// allowed between: a type name after `:`.
pub(crate) struct Context {
    pub(crate) after: Vec<Box<[u8]>>,
    pub(crate) table: Table,
}

/// The capture of a word is the first of these that applies: `context`,
/// `method`/`after`, `table`, `soft_table`, `before_table`, `after_word`,
/// `upper`, `capitalized`, `suffix`, `before`, `default`.
pub(crate) struct Words {
    /// The bytes a word continues with.
    pub(crate) continues: [bool; 256],
    pub(crate) contexts: Vec<Context>,
    /// By the token ending right where the word starts: `.field`.
    pub(crate) after: Literals,
    /// For a word that both `after` and `before` apply to: `.method(`.
    pub(crate) method: Option<u8>,
    pub(crate) table: Table,
    /// Words that count only before another word, a string or an opening
    /// bracket on the same line: `type Name`, but not `type = 1`.
    pub(crate) soft_table: Table,
    /// Words that count only where `before` applies: `len(`.
    pub(crate) before_table: Table,
    /// By the word before this one, with only whitespace between: `fn name`.
    pub(crate) after_word: Literals,
    /// `LIKE_THIS`, two characters or more.
    pub(crate) upper: Option<u8>,
    /// `LikeThis`.
    pub(crate) capitalized: Option<u8>,
    /// By the text right after the word, which becomes part of the token: `name!`.
    pub(crate) suffix: Literals,
    /// By the text after the word and any spaces: `name(`, `key =`.
    pub(crate) before: Literals,
    pub(crate) default: Option<u8>,
    /// Words that the name being defined follows: `fn`, `let`.
    pub(crate) defines: Vec<Box<[u8]>>,
}

impl Default for Words {
    fn default() -> Self {
        Self {
            continues: ident_bytes(&[]),
            contexts: Vec::new(),
            after: Vec::new(),
            method: None,
            table: Table::default(),
            soft_table: Table::default(),
            before_table: Table::default(),
            after_word: Vec::new(),
            upper: None,
            capitalized: None,
            suffix: Vec::new(),
            before: Vec::new(),
            default: None,
            defines: Vec::new(),
        }
    }
}

/// The identifier bytes (letters, digits, `_`, non-ASCII) and `extra`.
pub(crate) fn ident_bytes(extra: &[u8]) -> [bool; 256] {
    let mut bytes = [false; 256];
    for byte in 0..=u8::MAX {
        bytes[usize::from(byte)] = is_ident_start(byte) || byte.is_ascii_digit() || extra.contains(&byte);
    }
    bytes
}

fn find(literals: &Literals, matches: impl Fn(&[u8]) -> bool) -> Option<(usize, u8)> {
    literals.iter().find(|(literal, _)| matches(literal)).map(|(literal, capture)| (literal.len(), *capture))
}

fn is_upper(word: &[u8]) -> bool {
    let name = &word[word.iter().take_while(|&&byte| byte == b'_').count()..];
    word.len() > 1
        && name.first().is_some_and(u8::is_ascii_uppercase)
        && name.iter().all(|&byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_')
}

fn skip_spaces(text: &[u8]) -> &[u8] {
    &text[text.iter().take_while(|&&byte| matches!(byte, b' ' | b'\t')).count()..]
}

/// Whether a soft keyword followed by `rest` is used as a keyword: spaces,
/// then a word, a string or an opening bracket.
fn soft_applies(rest: &[u8], word_bytes: &[bool; 256]) -> bool {
    let next = skip_spaces(rest);
    next.len() < rest.len()
        && next.first().is_some_and(|&byte| {
            word_bytes[usize::from(byte)] || matches!(byte, b'"' | b'\'' | b'`' | b'{' | b'[' | b'(')
        })
}

impl Words {
    /// Whether the word `source[start..end]` is a name where it is defined:
    /// it follows one of `defines` and is not itself a table word (`let mut`).
    pub(crate) fn is_definition(&self, source: &[u8], start: usize, end: usize, previous: Previous) -> bool {
        previous.is_word
            && !self.defines.is_empty()
            && source[previous.end.min(start)..start].iter().all(u8::is_ascii_whitespace)
            && self.defines.iter().any(|word| **word == source[previous.start..previous.end])
            && !self.table.contains_key(&source[start..end])
    }

    /// The end and capture of the word starting at `start`.
    pub(crate) fn classify(&self, source: &[u8], start: usize, previous: Previous) -> (usize, Option<u8>) {
        let tail = &source[start + 1..];
        let end = start + 1 + tail.iter().position(|&byte| !self.continues[usize::from(byte)]).unwrap_or(tail.len());
        let word = &source[start..end];
        let rest = &source[end..];
        let suffix = find(&self.suffix, |suffix| rest.starts_with(suffix));
        if let Some((suffix_len, _)) = suffix
            && let Some(&capture) = self.table.get(&source[start..end + suffix_len])
        {
            return (end + suffix_len, Some(capture));
        }

        let previous_text = &source[previous.start..previous.end];
        let gap = &source[previous.end.min(start)..start];
        if !self.contexts.is_empty() && !previous_text.is_empty() && skip_spaces(gap).is_empty() {
            let mut contexts =
                self.contexts.iter().filter(|context| context.after.iter().any(|after| **after == *previous_text));
            if let Some(&capture) = contexts.find_map(|context| context.table.get(word)) {
                return (end, Some(capture));
            }
        }
        let next = skip_spaces(rest);
        let before = find(&self.before, |before| next.starts_with(before)).map(|(_, capture)| capture);
        if previous.end == start
            && let Some((_, capture)) = find(&self.after, |after| after == previous_text)
        {
            return (end, Some(if before.is_some() { self.method.unwrap_or(capture) } else { capture }));
        }
        if let Some(&capture) = self.table.get(word) {
            return (end, Some(capture));
        }
        if let Some(&capture) = self.soft_table.get(word)
            && soft_applies(rest, &self.continues)
        {
            return (end, Some(capture));
        }
        if before.is_some()
            && let Some(&capture) = self.before_table.get(word)
        {
            return (end, Some(capture));
        }
        if previous.is_word
            && !self.after_word.is_empty()
            && gap.iter().all(u8::is_ascii_whitespace)
            && let Some((_, capture)) = find(&self.after_word, |word| word == previous_text)
        {
            return (end, Some(capture));
        }
        if self.upper.is_some() && is_upper(word) {
            return (end, self.upper);
        }
        if self.capitalized.is_some() && word[0].is_ascii_uppercase() {
            return (end, self.capitalized);
        }
        if let Some((suffix_len, capture)) = suffix {
            return (end + suffix_len, Some(capture));
        }
        (end, before.or(self.default))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn literals(entries: &[(&str, u8)]) -> Literals {
        entries.iter().map(|(literal, capture)| (literal.as_bytes().into(), *capture)).collect()
    }

    fn table(entries: &[(&str, u8)]) -> Table {
        entries.iter().map(|(word, capture)| (Box::from(word.as_bytes()), *capture)).collect()
    }

    fn words() -> Words {
        Words {
            continues: ident_bytes(b"-"),
            contexts: vec![Context {
                after: vec![Box::from(*b":"), Box::from(*b".")],
                table: table(&[("int", 11), ("await", 12)]),
            }],
            after: literals(&[(".", 4)]),
            method: Some(5),
            table: table(&[("fn", 1), ("make!", 2), ("int", 15)]),
            soft_table: table(&[("type", 13)]),
            before_table: table(&[("len", 14)]),
            after_word: literals(&[("fn", 3)]),
            upper: Some(6),
            capitalized: Some(7),
            suffix: literals(&[("!", 8)]),
            before: literals(&[("(", 9)]),
            defines: Vec::new(),
            default: Some(10),
        }
    }

    /// Classifies the word at `start`, given the token before it.
    fn classify(source: &str, previous: (usize, usize, bool), start: usize) -> (&str, Option<u8>) {
        let previous = Previous { start: previous.0, end: previous.1, is_word: previous.2 };
        let (end, capture) = words().classify(source.as_bytes(), start, previous);
        (&source[start..end], capture)
    }

    #[test]
    fn ident_bytes_adds_the_extra_ones() {
        let bytes = ident_bytes(b"-$");
        assert!(bytes[usize::from(b'a')] && bytes[usize::from(b'7')] && bytes[usize::from(b'_')] && bytes[0xC3]);
        assert!(bytes[usize::from(b'-')] && bytes[usize::from(b'$')] && !bytes[usize::from(b'.')]);
        assert!(!ident_bytes(&[])[usize::from(b'-')]);
        assert!(!Words::default().continues[usize::from(b'$')]);
    }

    #[test]
    fn is_definition_follows_a_defining_word() {
        let mut words = Words { defines: vec![Box::from(*b"let"), Box::from(*b"mut")], ..Words::default() };
        words.table.insert(Box::from(*b"mut"), 1);
        let is_definition = |source: &str, previous: (usize, usize, bool), start: usize| {
            let previous = Previous { start: previous.0, end: previous.1, is_word: previous.2 };
            words.is_definition(source.as_bytes(), start, source.len(), previous)
        };
        assert!(is_definition("let  name", (0, 3, true), 5));
        assert!(is_definition("mut name", (0, 3, true), 4));
        // A table word is not a name, a use follows no defining word, and the two must be adjacent.
        assert!(!is_definition("let mut", (0, 3, true), 4));
        assert!(!is_definition("set name", (0, 3, true), 4));
        assert!(!is_definition("let (name", (0, 3, true), 5));
        assert!(!is_definition("let name", (0, 3, false), 4));
        assert!(!Words::default().is_definition(b"let name", 4, 8, Previous { start: 0, end: 3, is_word: true }));
    }

    #[test]
    fn find_returns_length_and_capture() {
        let literals = literals(&[("ab", 1), ("c", 2)]);
        assert_eq!(find(&literals, |literal| literal == b"c"), Some((1, 2)));
        assert_eq!(find(&literals, |literal| literal == b"d"), None);
    }

    #[test]
    fn is_upper_needs_two_characters() {
        assert!(is_upper(b"MAX_LEN") && is_upper(b"_A1") && is_upper(b"__X"));
        assert!(!is_upper(b"T") && !is_upper(b"Max") && !is_upper(b"_") && !is_upper(b"a_B"));
    }

    #[test]
    fn skip_spaces_stops_at_a_newline() {
        assert_eq!(skip_spaces(b" \t x"), b"x");
        assert_eq!(skip_spaces(b"\nx"), b"\nx");
        assert_eq!(skip_spaces(b""), b"");
    }

    #[test]
    fn soft_applies_before_a_name_string_or_bracket() {
        let applies = |rest: &[u8]| soft_applies(rest, &ident_bytes(b"#"));
        assert!(applies(b" Name =") && applies(b"\t\"x\"") && applies(b" {") && applies(b" (a"));
        assert!(applies(b" 0 | 1") && applies(b" #private"));
        assert!(!applies(b" = 1") && !applies(b"(x)") && !applies(b".x") && !applies(b" \n x") && !applies(b""));
    }

    #[test]
    fn classify_by_table_and_previous_word() {
        assert_eq!(classify("fn name", (0, 0, false), 0), ("fn", Some(1)));
        assert_eq!(classify("make!(x)", (0, 0, false), 0), ("make!", Some(2)));
        assert_eq!(classify("fn  Name(", (0, 2, true), 4), ("Name", Some(3)));
        // The token before must be a word, with only whitespace between.
        assert_eq!(classify("fn  name", (0, 2, false), 4), ("name", Some(10)));
        assert_eq!(classify("fn (name", (0, 2, true), 4), ("name", Some(10)));
        assert_eq!(classify("a-b c", (0, 0, false), 0), ("a-b", Some(10)));
    }

    #[test]
    fn classify_by_context() {
        assert_eq!(classify("x: int", (1, 2, false), 3), ("int", Some(11)));
        assert_eq!(classify("int", (0, 0, false), 0), ("int", Some(15)));
        assert_eq!(classify("x:\n  int", (1, 2, false), 5), ("int", Some(15)));
        // A context wins over `after`, which wins over the table.
        assert_eq!(classify("x.await", (1, 2, false), 2), ("await", Some(12)));
        assert_eq!(classify("x.fn", (1, 2, false), 2), ("fn", Some(4)));
    }

    #[test]
    fn classify_soft_and_called_words() {
        assert_eq!(classify("type Name", (0, 0, false), 0), ("type", Some(13)));
        assert_eq!(classify("type = 1", (0, 0, false), 0), ("type", Some(10)));
        assert_eq!(classify("len (x)", (0, 0, false), 0), ("len", Some(14)));
        assert_eq!(classify("len = 1", (0, 0, false), 0), ("len", Some(10)));
    }

    #[test]
    fn classify_by_neighbours_and_shape() {
        assert_eq!(classify("a.b", (1, 2, false), 2), ("b", Some(4)));
        assert_eq!(classify("a.b(", (1, 2, false), 2), ("b", Some(5)));
        // `..b` is not a field.
        assert_eq!(classify("a..b", (1, 3, false), 3), ("b", Some(10)));
        assert_eq!(classify("MAX(", (0, 0, false), 0), ("MAX", Some(6)));
        assert_eq!(classify("Some(", (0, 0, false), 0), ("Some", Some(7)));
        assert_eq!(classify("run!(", (0, 0, false), 0), ("run!", Some(8)));
        assert_eq!(classify("run(", (0, 0, false), 0), ("run", Some(9)));
        assert_eq!(classify("run  (", (0, 0, false), 0), ("run", Some(9)));
        assert_eq!(classify("run\n(", (0, 0, false), 0), ("run", Some(10)));
        assert_eq!(classify("run", (0, 0, false), 0), ("run", Some(10)));
        assert_eq!(Words::default().classify(b"run(", 0, Previous::default()), (3, None));
    }
}
