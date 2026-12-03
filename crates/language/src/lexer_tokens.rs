//! What the in-tree lexer knows about a buffer, from one pass per buffer
//! version: its highlights, where its strings and comments are and which
//! brackets pair up.

use std::ops::Range;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::OnceLock;

use lexer::Bracket;
use lexer::Class;
use rope::Point;
use smallvec::SmallVec;
use sum_tree::Bias;
use text::BufferSnapshot as TextBufferSnapshot;

use crate::HighlightId;
use crate::HighlightMap;
use crate::Language;
use crate::build_highlight_map;
use crate::highlight_id_for_name;
use crate::highlight_map::CaptureId;

/// Buffers larger than this are not lexed, as every edit lexes the whole buffer.
const MAX_BUFFER_LEN: usize = 1024 * 1024;

/// The highlights of the lexer's captures, which all its grammars share.
static HIGHLIGHT_MAP: LazyLock<HighlightMap> = LazyLock::new(|| build_highlight_map(&lexer::captures()));

/// What [`Tokens`] needs of the captures: which are escapes, and the `title` and `tag` ones.
static CAPTURE_KINDS: LazyLock<(Vec<bool>, Option<u8>, Option<u8>)> = LazyLock::new(|| {
    let captures = lexer::captures();
    let capture_ix = |name| captures.iter().position(|capture| *capture == name).map(|ix| ix as u8);
    (captures.iter().map(|capture| capture.contains("escape")).collect(), capture_ix("title"), capture_ix("tag"))
});

/// The keyword that gets its own highlight (`comment.todo`) where it opens a comment.
const COMMENT_KEYWORD: &[u8] = b"TODO";

/// Where the keyword starts in a comment that starts with `comment`, if only
/// the comment marker and spaces come before it and it is a whole word.
fn leading_comment_keyword(comment: &[u8]) -> Option<usize> {
    let start = comment
        .iter()
        .position(|byte| !(matches!(byte, b' ' | b'\t') || byte.is_ascii_punctuation() && *byte != b'_'))?;
    let rest = comment[start..].strip_prefix(COMMENT_KEYWORD)?;
    if rest.first().is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_') {
        return None;
    }
    Some(start)
}

/// Turns tokens into highlight runs: adjacent tokens with one highlight are
/// joined, so a comment made of several tokens is read for its keyword as a
/// whole, and the keyword opening a comment run gets its own highlight.
struct Runs<'a, F> {
    source: &'a [u8],
    /// The theme's `comment` highlight: doc comments (`comment.doc`) have another and are left alone.
    comment_id: Option<HighlightId>,
    keyword_id: Option<HighlightId>,
    open: Option<(Range<usize>, HighlightId)>,
    push: F,
}

impl<'a, F: FnMut(Range<usize>, HighlightId)> Runs<'a, F> {
    fn new(source: &'a str, push: F) -> Self {
        Self {
            source: source.as_bytes(),
            comment_id: highlight_id_for_name("comment"),
            keyword_id: highlight_id_for_name("comment.todo"),
            open: None,
            push,
        }
    }

    fn token(&mut self, token: &lexer::Token) {
        let id = token.capture.and_then(|capture| HIGHLIGHT_MAP.get(CaptureId(u32::from(capture))));
        let Some(id) = id else {
            return;
        };
        if let Some((run, open_id)) = &mut self.open
            && run.end == token.start
            && *open_id == id
        {
            run.end = token.end;
            return;
        }
        if let Some((run, id)) = self.open.replace((token.start..token.end, id)) {
            self.push_run(run, id);
        }
    }

    fn finish(mut self) {
        if let Some((run, id)) = self.open.take() {
            self.push_run(run, id);
        }
    }

    fn push_run(&mut self, run: Range<usize>, id: HighlightId) {
        if Some(id) == self.comment_id
            && let Some(keyword_id) = self.keyword_id
            && let Some(keyword) = leading_comment_keyword(&self.source[run.clone()])
        {
            let start = run.start + keyword;
            let end = start + COMMENT_KEYWORD.len();
            if run.start < start {
                (self.push)(run.start..start, id);
            }
            (self.push)(start..end, keyword_id);
            if end < run.end {
                (self.push)(end..run.end, id);
            }
        } else {
            (self.push)(run, id);
        }
    }
}

/// The interpreter named by a `#!` line, without its path and version.
fn shebang_interpreter(first_line: &str) -> Option<&str> {
    let mut words = first_line.strip_prefix("#!")?.split_ascii_whitespace();
    let mut program = words.next()?.rsplit('/').next()?;
    if program == "env" {
        program = words.find(|word| !word.starts_with('-'))?;
    }
    Some(program.trim_end_matches(|char: char| char.is_ascii_digit() || char == '.'))
}

/// The grammar for a buffer whose language has none of its own (Plain Text,
/// or no language): by the file name, then its extension, then a `#!` line.
pub(crate) fn grammar_for_file(file_name: Option<&str>, text: &TextBufferSnapshot) -> Option<&'static lexer::Grammar> {
    file_name
        .and_then(|file_name| lexer::grammar(file_name).or_else(|| lexer::grammar(file_name.rsplit_once('.')?.1)))
        .or_else(|| {
            let first_line_end = text.clip_point(Point::new(0, 256), Bias::Left);
            let first_line = text.text_for_range(Point::zero()..first_line_end).collect::<String>();
            lexer::grammar(shebang_interpreter(&first_line)?)
        })
}

const fn closing_bracket(open: u8) -> u8 {
    match open {
        b'(' => b')',
        b'<' => b'>',
        // `[` and `{` are two before their closing brackets.
        _ => open + 2,
    }
}

const NO_PARENT: u32 = u32::MAX;

/// A highlighted range: its start, its end and its highlight.
pub(crate) type Run = (u32, u32, HighlightId);

/// For each of `pairs`, which are ordered by opening bracket and never cross,
/// the index of the innermost pair around it.
fn pair_parents(pairs: &[(u32, u32)]) -> Vec<u32> {
    let mut parents = Vec::with_capacity(pairs.len());
    // The pairs still open at the current one, innermost last.
    let mut around = Vec::<u32>::new();
    for (ix, &(open, _)) in pairs.iter().enumerate() {
        while around.pop_if(|outer| pairs[*outer as usize].1 < open).is_some() {}
        parents.push(around.last().copied().unwrap_or(NO_PARENT));
        around.push(ix as u32);
    }
    parents
}

/// The index of the first of `runs` that ends after `offset`.
pub(crate) fn first_run_after(runs: &[Run], offset: usize) -> usize {
    runs.partition_point(|(_, end, _)| *end as usize <= offset)
}

/// The highlights of `source` as `grammar` reads it, within `range` and
/// relative to its start, without the rest of what [`Tokens`] finds.
pub(crate) fn highlight_text(
    grammar: &lexer::Grammar,
    source: &str,
    range: Range<usize>,
) -> Vec<(Range<usize>, HighlightId)> {
    let mut highlighted = Vec::new();
    let mut runs = Runs::new(source, |run: Range<usize>, id| {
        if run.start < range.end && range.start < run.end {
            highlighted.push((run.start.max(range.start) - range.start..run.end.min(range.end) - range.start, id));
        }
    });
    grammar.lex_regions(source, &mut |token| runs.token(&token), &mut |_, _, _| {});
    runs.finish();
    highlighted
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Tokens {
    /// Highlighted ranges in order.
    runs: Vec<Run>,
    /// Strings and comments in order, adjacent tokens of one class joined.
    regions: Vec<(u32, u32, Class)>,
    /// What to spell check, in order: `regions` without escapes, and names where they are defined.
    prose: Vec<(u32, u32)>,
    /// Offsets of matched brackets, ordered by the opening one. Each is one byte.
    pairs: Vec<(u32, u32)>,
    /// For each of `pairs`, the index of the innermost pair around it, or [`NO_PARENT`].
    pair_parents: Vec<u32>,
    /// Offsets of the opening brackets nothing closes before the end, in order.
    unclosed: Vec<u32>,
    /// The parts another grammar lexed, with that grammar's name, ordered by start.
    embedded: Vec<(u32, u32, &'static str)>,
    /// Markup headings (`title` tokens), in order.
    headings: Vec<(u32, u32)>,
    /// Tag names (`tag` tokens), in order.
    tags: Vec<(u32, u32)>,
}

impl Tokens {
    pub(crate) fn new(grammar: &'static lexer::Grammar, source: &str) -> Self {
        let mut highlighted = Vec::new();
        let mut runs = Runs::new(source, |range: Range<usize>, id| {
            highlighted.push((range.start as u32, range.end as u32, id));
        });
        let (is_escape, title, tag) = &*CAPTURE_KINDS;
        let mut tokens = Self::default();
        let mut embedded = Vec::new();
        // Unmatched opening brackets, innermost last.
        let mut open = Vec::<(u8, u32)>::new();
        let bytes = source.as_bytes();
        let mut sink = |token: lexer::Token| {
            runs.token(&token);
            let (start, end) = (token.start as u32, token.end as u32);
            if token.capture.is_some() {
                if token.capture == *title {
                    tokens.headings.push((start, end));
                } else if token.capture == *tag {
                    tokens.tags.push((start, end));
                }
            }
            match token.bracket {
                // Paired by character: a pair's index means something else in an embedded grammar.
                Some(Bracket::Open(_)) => open.push((bytes[token.start], start)),
                // Closes the nearest open bracket of its kind, dropping the unclosed ones inside.
                Some(Bracket::Close(_)) => {
                    let close = bytes[token.start];
                    if let Some(ix) = open.iter().rposition(|(open, _)| closing_bracket(*open) == close) {
                        tokens.pairs.push((open[ix].1, start));
                        open.truncate(ix);
                    }
                }
                None => {}
            }
            if token.class != Class::Code {
                match tokens.regions.last_mut() {
                    Some((_, last_end, class)) if *last_end == start && *class == token.class => *last_end = end,
                    _ => tokens.regions.push((start, end, token.class)),
                }
            }
            let is_escape = token.capture.is_some_and(|capture| is_escape[usize::from(capture)]);
            if is_escape || token.class == Class::Code && !token.definition {
                return;
            }
            match tokens.prose.last_mut() {
                Some((_, last_end)) if *last_end == start => *last_end = end,
                _ => tokens.prose.push((start, end)),
            }
        };
        grammar.lex_regions(source, &mut sink, &mut |start, end, child| {
            embedded.push((start as u32, end as u32, child.name()));
        });
        runs.finish();
        embedded.sort_unstable_by_key(|(start, ..)| *start);
        tokens.embedded = embedded;
        tokens.unclosed = open.into_iter().map(|(_, start)| start).collect();
        tokens.runs = highlighted;
        tokens.pairs.sort_unstable();
        tokens.pair_parents = pair_parents(&tokens.pairs);
        tokens
    }

    /// Every highlight run, in order.
    pub(crate) fn runs(&self) -> &[Run] {
        &self.runs
    }

    /// The highlight runs overlapping `range`, clipped to it.
    pub(crate) fn highlight_runs(&self, range: Range<usize>) -> impl Iterator<Item = (Range<usize>, HighlightId)> {
        self.runs[first_run_after(&self.runs, range.start)..]
            .iter()
            .take_while(move |(start, ..)| (*start as usize) < range.end)
            .map(move |&(start, end, id)| ((start as usize).max(range.start)..(end as usize).min(range.end), id))
    }

    /// The class of each string or comment that `offset` is in or at an end
    /// of, and whether it is strictly inside.
    pub(crate) fn classes_at(&self, offset: usize) -> impl Iterator<Item = (Class, bool)> {
        let first = self.regions.partition_point(|(_, end, _)| (*end as usize) < offset);
        self.regions[first..]
            .iter()
            .take_while(move |(start, ..)| *start as usize <= offset)
            .map(move |&(start, end, class)| (class, (start as usize) < offset && offset < end as usize))
    }

    /// The string or comment that ends at `end`.
    pub(crate) fn region_ending_at(&self, end: usize) -> Option<Range<usize>> {
        let region = self.regions.binary_search_by_key(&(end as u32), |(_, end, _)| *end).ok()?;
        Some(self.regions[region].0 as usize..end)
    }

    /// The prose ranges overlapping `range`.
    pub(crate) fn prose_ranges(&self, range: Range<usize>) -> impl Iterator<Item = Range<usize>> {
        let first = self.prose.partition_point(|(_, end)| *end as usize <= range.start);
        self.prose[first..]
            .iter()
            .take_while(move |(start, _)| (*start as usize) < range.end)
            .map(|&(start, end)| start as usize..end as usize)
    }

    /// What a bracket indents, for the brackets whose span overlaps `range`:
    /// from the opening bracket to the closing one, or to `usize::MAX` if it is unclosed.
    pub(crate) fn indent_ranges(&self, range: Range<usize>) -> Vec<Range<usize>> {
        let mut ranges = self.bracket_pairs(range.clone()).map(|(open, close)| open..close).collect::<Vec<_>>();
        let unclosed = self.unclosed.iter().map(|open| *open as usize).filter(|open| *open < range.end);
        ranges.extend(unclosed.map(|open| open..usize::MAX));
        ranges.sort_unstable_by_key(|range| range.start);
        ranges
    }

    /// The name of the innermost embedded grammar that lexed `offset`, ends included.
    pub(crate) fn embedded_at(&self, offset: usize) -> Option<&'static str> {
        let end = self.embedded.partition_point(|(start, ..)| *start as usize <= offset);
        self.embedded[..end].iter().rev().find(|(_, end, _)| offset <= *end as usize).map(|(.., name)| *name)
    }

    pub(crate) fn headings(&self) -> impl Iterator<Item = Range<usize>> {
        self.headings.iter().map(|&(start, end)| start as usize..end as usize)
    }

    /// The smallest of what holds `range` and is larger than it: a
    /// highlighted token, a string or comment, or a bracket pair, first
    /// without and then with its brackets.
    pub(crate) fn enclosing_range(&self, range: Range<usize>) -> Option<Range<usize>> {
        let holds = |candidate: &Range<usize>| {
            candidate.start <= range.start && range.end <= candidate.end && candidate.len() > range.len()
        };
        let run = self.runs.partition_point(|(_, end, _)| (*end as usize) < range.end);
        let region = self.regions.partition_point(|(_, end, _)| (*end as usize) < range.end);
        let tokens = [
            self.runs.get(run).map(|&(start, end, _)| start as usize..end as usize),
            self.regions.get(region).map(|&(start, end, _)| start as usize..end as usize),
        ];
        let brackets = self.bracket_pairs(range.clone()).flat_map(|(open, close)| [open + 1..close, open..close + 1]);
        tokens.into_iter().flatten().chain(brackets).filter(holds).min_by_key(Range::len)
    }

    /// Where the item that starts at `start` ends: after its first `{}`
    /// block, or after a `;` before any block.
    fn item_end(&self, source: &[u8], start: usize) -> usize {
        let mut offset = start;
        while offset < source.len() {
            let region = self.regions.partition_point(|(_, end, _)| *end as usize <= offset);
            if let Some(&(region_start, region_end, _)) = self.regions.get(region)
                && region_start as usize <= offset
            {
                offset = region_end as usize;
                continue;
            }
            let close = || {
                let pair = self.pairs.binary_search_by_key(&(offset as u32), |(open, _)| *open).ok()?;
                Some(self.pairs[pair].1 as usize + 1)
            };
            match source[offset] {
                b';' => return offset + 1,
                b'{' => return close().unwrap_or(source.len()),
                b'(' | b'[' => offset = close().unwrap_or(offset + 1),
                _ => offset += 1,
            }
        }
        source.len()
    }

    /// The items an attribute (`#[...]`) that `is_marked` accepts is on, from the attribute to the item's end.
    pub(crate) fn attributed_items(&self, source: &str, is_marked: impl Fn(&str) -> bool) -> Vec<Range<usize>> {
        let bytes = source.as_bytes();
        let mut items = Vec::new();
        for &(open, close) in &self.pairs {
            let (open, close) = (open as usize, close as usize);
            if bytes[open] == b'[' && open > 0 && bytes[open - 1] == b'#' && is_marked(&source[open - 1..=close]) {
                items.push(open - 1..self.item_end(bytes, close + 1));
            }
        }
        items
    }

    /// For a `>` at `close` that ends an opening tag: the tag's name. Empty for a fragment (`<>`).
    pub(crate) fn opened_tag<'a>(&self, source: &'a str, close: usize) -> Option<&'a str> {
        let bytes = source.as_bytes();
        if close > 0 && bytes[close - 1] == b'<' {
            return self.classes_at(close).all(|(class, _)| class == Class::Text).then_some("");
        }
        let tag = self.tags.partition_point(|(_, end)| *end as usize <= close).checked_sub(1)?;
        let (start, end) = (self.tags[tag].0 as usize, self.tags[tag].1 as usize);
        (bytes[start - 1] == b'<' && self.tag_close(bytes, end) == Some(close) && bytes[close - 1] != b'/')
            .then(|| &source[start..end])
    }

    /// The offset of the `>` that ends the tag whose name ends at `name_end`.
    fn tag_close(&self, source: &[u8], name_end: usize) -> Option<usize> {
        let mut offset = name_end;
        while offset < source.len() {
            match source[offset] {
                b'>' => return Some(offset),
                b'<' => return None,
                b'{' => {
                    let pair = self.pairs.binary_search_by_key(&(offset as u32), |(open, _)| *open).ok()?;
                    offset = self.pairs[pair].1 as usize + 1;
                }
                quote @ (b'"' | b'\'') => offset += 2 + source[offset + 1..].iter().position(|byte| *byte == quote)?,
                _ => offset += 1,
            }
        }
        None
    }

    /// How many more tags named `name` open than close, self-closing ones not counted.
    pub(crate) fn unclosed_tags(&self, source: &str, name: &str) -> isize {
        let bytes = source.as_bytes();
        let mut unclosed = 0;
        for &(start, end) in &self.tags {
            let (start, end) = (start as usize, end as usize);
            if &source[start..end] != name {
                continue;
            }
            if bytes[start - 1] == b'/' {
                unclosed -= 1;
            } else if self.tag_close(bytes, end).is_none_or(|close| bytes[close - 1] != b'/') {
                unclosed += 1;
            }
        }
        unclosed
    }

    /// The offsets of each bracket pair whose span, brackets included,
    /// overlaps `range`, ordered by the opening bracket: the pairs around
    /// `range.start`, then those opening in the range.
    pub(crate) fn bracket_pairs(&self, range: Range<usize>) -> impl Iterator<Item = (usize, usize)> {
        let first = self.pairs.partition_point(|(open, _)| (*open as usize) < range.start);
        let end = first + self.pairs[first..].partition_point(|(open, _)| (*open as usize) < range.end);
        // Only the pair opening last before the range and the pairs around it can reach into the range.
        let mut around = SmallVec::<[(u32, u32); 8]>::new();
        let mut ix = first.checked_sub(1).map_or(NO_PARENT, |ix| ix as u32);
        while ix != NO_PARENT {
            let pair = self.pairs[ix as usize];
            if pair.1 as usize + 1 > range.start {
                around.push(pair);
            }
            ix = self.pair_parents[ix as usize];
        }
        around
            .into_iter()
            .rev()
            .chain(self.pairs[first..end].iter().copied())
            .map(|(open, close)| (open as usize, close as usize))
    }
}

/// A buffer's grammar and the tokens of one version of its text: lexed on the
/// first read and shared by every snapshot of that version.
#[derive(Clone)]
pub(crate) struct LexerTokens {
    grammar: &'static lexer::Grammar,
    /// Whether the tokens also answer for scopes, spell check and brackets,
    /// or only for highlights.
    structural: bool,
    tokens: Arc<OnceLock<Option<Tokens>>>,
}

impl LexerTokens {
    /// For a language the lexer has a grammar for, by the language's name.
    pub(crate) fn for_language(language: Option<&Language>) -> Option<Self> {
        let language = language?;
        let grammar = lexer::grammar(language.name().as_ref())?;
        Some(Self { grammar, structural: true, tokens: Arc::default() })
    }

    /// Highlights only, for a buffer whose language is not this grammar's.
    pub(crate) fn for_grammar(grammar: &'static lexer::Grammar) -> Self {
        Self { grammar, structural: false, tokens: Arc::default() }
    }

    pub(crate) const fn grammar(&self) -> &'static lexer::Grammar {
        self.grammar
    }

    pub(crate) const fn structural(&self) -> bool {
        self.structural
    }

    /// Forgets the tokens, as the text changed. Clones keep those of the text they were made for.
    pub(crate) fn reset(&mut self) {
        self.tokens = Arc::default();
    }

    /// The tokens of `text`, which is the text of every call since the last
    /// reset. `None` for a buffer too large to lex on every edit.
    pub(crate) fn tokens(&self, text: &TextBufferSnapshot) -> Option<&Tokens> {
        self.tokens
            .get_or_init(|| {
                (text.len() <= MAX_BUFFER_LEN).then(|| {
                    let source = text.text_for_range(0..text.len()).collect::<String>();
                    Tokens::new(self.grammar, &source)
                })
            })
            .as_ref()
    }
}

#[cfg(test)]
mod tests {
    use text::Buffer as TextBuffer;
    use text::BufferId;

    use super::*;
    use crate::LanguageConfig;
    use crate::LanguageName;

    fn tokens(source: &str) -> Tokens {
        Tokens::new(lexer::grammar("rust").unwrap(), source)
    }

    fn language(name: &str) -> Language {
        Language::new(LanguageConfig { name: LanguageName::new(name), ..Default::default() })
    }

    #[test]
    fn new_joins_regions_and_keeps_prose_and_defined_names() {
        let source = "let a = \"x\\ny\"; // c\n/* d */";
        let tokens = tokens(source);
        let regions = tokens.regions.iter().map(|&(start, end, class)| (&source[start as usize..end as usize], class));
        assert_eq!(
            regions.collect::<Vec<_>>(),
            [("\"x\\ny\"", Class::String), ("// c", Class::Comment), ("/* d */", Class::Comment)]
        );
        let prose = tokens.prose.iter().map(|&(start, end)| &source[start as usize..end as usize]);
        // `a` is defined here; a use of it would not be prose.
        assert_eq!(prose.collect::<Vec<_>>(), ["a", "\"x", "y\"", "// c", "/* d */"]);
    }

    #[test]
    fn new_highlights_runs_and_comment_keywords() {
        let theme = theme::theme().syntax();
        let source = "// TODO: x\n/* a */ fn main() { let s = \"a\\n\"; }\n";
        let tokens = tokens(source);
        let runs = tokens
            .highlight_runs(0..source.len())
            .map(|(range, id)| (&source[range], theme.get_capture_name(id).unwrap()))
            .collect::<Vec<_>>();
        let expected = [
            ("// ", "comment"),
            ("TODO", "comment.todo"),
            (": x", "comment"),
            // The comment's tokens are joined into one run.
            ("/* a */", "comment"),
            ("fn", "keyword"),
            ("main", "function"),
            ("\"a", "string"),
            ("\\n", "string.escape"),
            ("\"", "string"),
        ];
        for run in expected {
            assert!(runs.contains(&run), "{run:?}: {runs:?}");
        }
        // Runs are clipped to the range.
        let clipped = tokens.highlight_runs(1..2).collect::<Vec<_>>();
        assert_eq!(clipped.len(), 1);
        assert_eq!(clipped[0].0, 1..2);
        assert_eq!(tokens.highlight_runs(3..3).count(), 0);
        assert_eq!(first_run_after(tokens.runs(), 0), 0);
        assert_eq!(first_run_after(tokens.runs(), source.len()), tokens.runs().len());
    }

    #[test]
    fn highlight_text_matches_the_token_runs() {
        let grammar = lexer::grammar("rust").unwrap();
        // A subrange inside a string, one cutting a comment keyword, and the whole text.
        let source = "// TODO: x\nfn main() { let s = \"abcdef\"; }\n";
        let string = source.find("cd").unwrap();
        for range in [string..string + 2, 1..5, 0..source.len(), 3..3] {
            let expected = Tokens::new(grammar, source)
                .highlight_runs(range.clone())
                .map(|(run, id)| (run.start - range.start..run.end - range.start, id))
                .collect::<Vec<_>>();
            assert_eq!(highlight_text(grammar, source, range.clone()), expected, "{range:?}");
        }
        assert_eq!(highlight_text(grammar, source, string..string + 2).len(), 1);
    }

    #[test]
    fn leading_comment_keyword_needs_only_a_marker_before_it() {
        let keyword = |comment: &str| leading_comment_keyword(comment.as_bytes());
        assert_eq!(keyword("// TODO: x"), Some(3));
        assert_eq!(keyword("//TODO(neo)"), Some(2));
        assert_eq!(keyword("/// TODO"), Some(4));
        assert_eq!(keyword("# TODO fix"), Some(2));
        assert_eq!(keyword("<!-- TODO -->"), Some(5));
        assert_eq!(keyword(" *\tTODO"), Some(3));
        assert_eq!(keyword("TODO"), Some(0));
        assert_eq!(keyword("// see TODO"), None);
        assert_eq!(keyword("// TODOs"), None);
        assert_eq!(keyword("// TODO_LIST"), None);
        assert_eq!(keyword("// MY_TODO"), None);
        assert_eq!(keyword("// _TODO"), None);
        assert_eq!(keyword("// todo"), None);
        assert_eq!(keyword("// é TODO"), None);
        assert_eq!(keyword("// "), None);
        assert_eq!(keyword(""), None);
    }

    #[test]
    fn runs_split_plain_comments_around_the_keyword() {
        let theme = theme::theme().syntax();
        let runs = |source: &'static str| {
            let mut pushed = Vec::new();
            let mut runs = Runs::new(source, |range: Range<usize>, id| {
                pushed.push((&source[range], theme.get_capture_name(id).unwrap()));
            });
            lexer::grammar("rust").unwrap().lex_regions(source, &mut |token| runs.token(&token), &mut |_, _, _| {});
            runs.finish();
            pushed
        };
        // No empty run after a keyword that ends the comment.
        assert_eq!(runs("// TODO"), [("// ", "comment"), ("TODO", "comment.todo")]);
        assert_eq!(runs("/* TODO a */"), [("/* ", "comment"), ("TODO", "comment.todo"), (" a */", "comment")]);
        assert_eq!(runs("// see TODO"), [("// see TODO", "comment")]);
        // Doc comments are left alone.
        assert_eq!(runs("/// TODO"), [("/// TODO", "comment.doc")]);
    }

    #[test]
    fn for_grammar_is_highlight_only() {
        let tokens = LexerTokens::for_grammar(lexer::grammar("toml").unwrap());
        assert!(!tokens.structural());
        assert_eq!(tokens.grammar().name(), "toml");
        assert!(LexerTokens::for_language(Some(&language("Rust"))).unwrap().structural());
    }

    #[test]
    fn new_pairs_brackets_outside_strings_and_comments() {
        let source = "f(a[0], \")\") { // }\n}";
        let pairs = tokens(source).pairs;
        let at = |text: &str| source.find(text).unwrap() as u32;
        assert_eq!(pairs, [(at("("), at(") {")), (at("["), at("]")), (at("{"), source.len() as u32 - 1)]);
        // A close takes the nearest open of its kind; what stays unclosed is dropped.
        assert_eq!(tokens("( [ ) ]").pairs, [(0, 4)]);
        assert_eq!(tokens(") ( (").pairs, []);
    }

    #[test]
    fn grammar_for_file_reads_name_extension_and_shebang() {
        let grammar = |file_name: Option<&str>, first_line: &str| {
            let buffer = TextBuffer::new(BufferId::new(1).unwrap(), first_line);
            grammar_for_file(file_name, buffer.snapshot()).map(lexer::Grammar::name)
        };
        assert_eq!(grammar(Some("Cargo.toml"), ""), Some("toml"));
        assert_eq!(grammar(Some("Dockerfile"), ""), Some("dockerfile"));
        assert_eq!(grammar(Some("app.lua"), ""), Some("lua"));
        assert_eq!(grammar(Some("main.c"), ""), Some("c"));
        assert_eq!(grammar(Some("run"), "#!/usr/bin/env ruby"), Some("ruby"));
        assert_eq!(grammar(None, "#!/bin/sh"), Some("bash"));
        assert_eq!(grammar(Some("notes.txt"), "hello"), None);
        assert_eq!(grammar(None, ""), None);
        // A long first line is cut on a character boundary: byte 256 is inside an `é` here.
        assert_eq!(grammar(None, &format!("a{}", "é".repeat(200))), None);
        assert_eq!(grammar(None, &format!("#!/bin/sh {}", "é".repeat(200))), Some("bash"));
    }

    #[test]
    fn shebang_interpreter_drops_path_and_version() {
        assert_eq!(shebang_interpreter("#!/bin/sh"), Some("sh"));
        assert_eq!(shebang_interpreter("#! /usr/bin/python3.12 -u"), Some("python"));
        assert_eq!(shebang_interpreter("#!/usr/bin/env -S ruby -w"), Some("ruby"));
        assert_eq!(shebang_interpreter("#!/usr/bin/env"), None);
        assert_eq!(shebang_interpreter("# not one"), None);
        assert_eq!(shebang_interpreter(""), None);
    }

    #[test]
    fn closing_brackets() {
        assert_eq!(b"([{<".map(closing_bracket), *b")]}>");
    }

    #[test]
    fn classes_at_tells_inside_from_boundary() {
        // Offsets: `"ab"` is 0..4, `// c` is 5..9.
        let tokens = tokens("\"ab\" // c\nx");
        let classes = |offset| tokens.classes_at(offset).collect::<Vec<_>>();
        assert_eq!(classes(0), [(Class::String, false)]);
        assert_eq!(classes(2), [(Class::String, true)]);
        assert_eq!(classes(4), [(Class::String, false)]);
        assert_eq!(classes(5), [(Class::Comment, false)]);
        assert_eq!(classes(9), [(Class::Comment, false)]);
        assert_eq!(classes(10), []);
        assert_eq!(classes(11), []);
        // Two regions meet at offset 3.
        let tokens = self::tokens("\"a\"/**/");
        assert_eq!(tokens.classes_at(3).collect::<Vec<_>>(), [(Class::String, false), (Class::Comment, false)]);
    }

    #[test]
    fn prose_ranges_overlap_the_range() {
        let tokens = tokens("\"ab\" // c\n\"d\"");
        let ranges = |range| tokens.prose_ranges(range).collect::<Vec<_>>();
        assert_eq!(ranges(0..14), [0..4, 5..9, 10..13]);
        assert!(ranges(4..5).is_empty());
        assert_eq!(ranges(3..6), [0..4, 5..9]);
        assert!(ranges(9..10).is_empty());
    }

    #[test]
    fn bracket_pairs_overlap_the_range() {
        // `(` 0, `[` 2, `]` 4, `)` 6, `{` 8, `}` 9.
        let tokens = tokens("( [ ] ) {}");
        let pairs = |range| tokens.bracket_pairs(range).collect::<Vec<_>>();
        assert_eq!(pairs(0..10), [(0, 6), (2, 4), (8, 9)]);
        assert_eq!(pairs(3..4), [(0, 6), (2, 4)]);
        assert_eq!(pairs(5..6), [(0, 6)]);
        assert_eq!(pairs(7..8), []);
        assert_eq!(pairs(7..9), [(8, 9)]);
        assert_eq!(pairs(4..4), [(0, 6), (2, 4)]);
        assert_eq!(pairs(7..7), []);

        // Siblings closed before the range are left out, however deep they are.
        // `(` 0, `[` 1, `{` 2, `}` 3, `]` 4, `(` 5, `)` 6, `{` 8, `[` 9, `]` 11, `}` 12, `)` 13.
        let nested = self::tokens("([{}]() {[ ]})");
        let pairs = |range| nested.bracket_pairs(range).collect::<Vec<_>>();
        assert_eq!(nested.pair_parents, [NO_PARENT, 0, 1, 0, 0, 4]);
        assert_eq!(pairs(7..8), [(0, 13)]);
        assert_eq!(pairs(10..11), [(0, 13), (8, 12), (9, 11)]);
        assert_eq!(pairs(6..9), [(0, 13), (5, 6), (8, 12)]);
        assert_eq!(pairs(3..4), [(0, 13), (1, 4), (2, 3)]);

        let depth = 200;
        let deep = "(".repeat(depth) + "x" + &")".repeat(depth) + " []";
        let deep_tokens = self::tokens(&deep);
        assert_eq!(deep_tokens.bracket_pairs(depth..depth + 1).count(), depth);
        // Past the ten innermost closing brackets, only the pairs still open remain.
        let outer = deep_tokens.bracket_pairs(depth + 10..depth + 11).collect::<Vec<_>>();
        assert_eq!(outer.len(), depth - 9);
        assert_eq!((outer[0], outer[outer.len() - 1]), ((0, 2 * depth), (depth - 10, depth + 10)));
        assert_eq!(
            deep_tokens.bracket_pairs(2 * depth + 1..deep.len()).collect::<Vec<_>>(),
            [(2 * depth + 2, 2 * depth + 3)]
        );
    }

    #[test]
    fn bracket_pairs_match_a_linear_scan() {
        let linear = |tokens: &Tokens, range: Range<usize>| {
            tokens
                .pairs
                .iter()
                .filter(|(open, close)| (*open as usize) < range.end && *close as usize + 1 > range.start)
                .map(|&(open, close)| (open as usize, close as usize))
                .collect::<Vec<_>>()
        };
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut random = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        };
        let mut sources = vec![
            String::new(),
            "f(a[0], \")\") { // }\n}".to_owned(),
            "( [ ) ] } {".to_owned(),
            "fn a() { b(c[1], [d, (e)]); }\nfn f() { g({ h }) }".to_owned(),
        ];
        for _ in 0..40 {
            let len = random(48);
            sources.push(std::iter::repeat_with(|| char::from(b"(([[{{)]} a"[random(11)])).take(len).collect());
        }
        for source in sources {
            let tokens = tokens(&source);
            assert_eq!(tokens.pair_parents.len(), tokens.pairs.len());
            for start in 0..=source.len() {
                for end in start..=source.len() {
                    let found = tokens.bracket_pairs(start..end).collect::<Vec<_>>();
                    assert_eq!(found, linear(&tokens, start..end), "{source:?} {start}..{end}");
                }
            }
        }
    }

    #[test]
    fn pair_parents_are_the_innermost_pairs_around() {
        assert!(pair_parents(&[]).is_empty());
        assert_eq!(
            pair_parents(&[(0, 9), (1, 2), (3, 8), (4, 5), (6, 7), (10, 11)]),
            [NO_PARENT, 0, 0, 2, 2, NO_PARENT]
        );
    }

    #[test]
    fn indent_ranges_include_unclosed_brackets() {
        // `{` 0, `(` 2, `)` 4, `[` 6.
        let tokens = tokens("{ ( ) [");
        assert_eq!(tokens.unclosed, [0, 6]);
        assert_eq!(tokens.indent_ranges(0..7), [0..usize::MAX, 2..4, 6..usize::MAX]);
        assert_eq!(tokens.indent_ranges(5..6), vec![0..usize::MAX]);
    }

    #[test]
    fn for_language_needs_a_lexer_grammar() {
        assert!(LexerTokens::for_language(Some(&language("Rust"))).is_some());
        assert!(LexerTokens::for_language(Some(&language("No Such Language"))).is_none());
        assert!(LexerTokens::for_language(None).is_none());
    }

    #[test]
    fn embedded_parts_name_their_grammar_and_headings_are_listed() {
        let source = "# T\n```rust\nfn a() {}\n```\n## U\n";
        let tokens = Tokens::new(lexer::grammar("markdown").unwrap(), source);
        assert_eq!(tokens.embedded_at(source.find("fn").unwrap()), Some("rust"));
        assert_eq!(tokens.embedded_at(0), None);
        assert_eq!(tokens.embedded_at(source.len()), None);
        assert_eq!(tokens.embedded.iter().map(|(.., name)| *name).collect::<Vec<_>>(), ["rust"]);
        let headings = tokens.headings().map(|range| &source[range]).collect::<Vec<_>>();
        assert_eq!(headings, ["# T", "## U"]);
        assert!(self::tokens("fn a() {}").embedded.is_empty());
    }

    #[test]
    fn enclosing_range_grows_from_token_to_brackets() {
        let source = r#"fn a() { b("xy") }"#;
        let tokens = tokens(source);
        let grow = |range: Range<usize>| tokens.enclosing_range(range).map(|range| &source[range]);
        assert_eq!(grow(12..12), Some(r#""xy""#));
        assert_eq!(grow(11..15), Some(r#"("xy")"#));
        assert_eq!(grow(10..16), Some(r#" b("xy") "#));
        assert_eq!(grow(8..17), Some(r#"{ b("xy") }"#));
        assert_eq!(grow(7..18), None);
        assert_eq!(grow(0..source.len()), None);
    }

    #[test]
    fn region_ending_at_finds_the_comment() {
        let tokens = tokens("// c\nx /* d */");
        assert_eq!(tokens.region_ending_at(4), Some(0..4));
        assert_eq!(tokens.region_ending_at(14), Some(7..14));
        assert_eq!(tokens.region_ending_at(6), None);
    }

    #[test]
    fn attributed_items_run_from_the_attribute_to_the_item_end() {
        let source = "fn prod() {\n    helper_prod();\n}\n\n#[cfg(not(test))]\nfn not_test() {\n    helper_not_test();\n}\n\n\
            #[cfg(any(test, feature = \"test-support\"))]\npub fn support() {\n    helper_support();\n}\n\n\
            #[cfg(test)]\nuse a::b;\nfn after_use() { helper_after_use(); }\n\n\
            #[cfg(test)]\nmod tests {\n    use super::*;\n\n    fn fixture() {\n        helper_fixture();\n    }\n\n\
            #[test]\n    // A comment between the attributes and the item; with a brace {.\n    #[should_panic]\n\
            fn case(a: [u8; 2]) {\n        assert_eq!(helper_macro(), 1);\n    }\n}\n";
        let items = tokens(source).attributed_items(source, crate::test_code::is_test_attribute);
        let in_test = |name: &str| {
            let start = source.find(name).unwrap();
            items.iter().any(|item| item.start <= start && start + name.len() <= item.end)
        };
        assert!(!in_test("helper_prod"));
        assert!(!in_test("helper_not_test"));
        assert!(in_test("helper_support"));
        // An item without a block ends at its `;`.
        assert!(in_test("use a::b;"));
        assert!(!in_test("helper_after_use"));
        assert!(in_test("helper_fixture"));
        assert!(in_test("helper_macro"));
        assert!(in_test("mod tests"));
    }

    #[test]
    fn tags_report_what_they_open_and_whether_it_is_closed() {
        let source = r#"const a = <div className="a>b" onClick={() => {}}>x</div>; const b = <p><br /><>;"#;
        let tokens = Tokens::new(lexer::grammar("javascript").unwrap(), source);
        let opened = |text: &str| tokens.opened_tag(source, source.find(text).unwrap() + text.len() - 1);
        assert_eq!(opened("{}}>"), Some("div"));
        assert_eq!(opened("<p>"), Some("p"));
        assert_eq!(opened("<>"), Some(""));
        // Not the `>` of an attribute's string, an arrow, a closing or a self-closing tag.
        assert_eq!(opened("\"a>"), None);
        assert_eq!(opened("=>"), None);
        assert_eq!(opened("</div>"), None);
        assert_eq!(opened("<br />"), None);

        assert_eq!(tokens.unclosed_tags(source, "div"), 0);
        assert_eq!(tokens.unclosed_tags(source, "p"), 1);
        assert_eq!(tokens.unclosed_tags(source, "br"), 0);
    }

    #[test]
    fn tokens_are_lexed_once_per_reset() {
        let mut lexer_tokens = LexerTokens::for_language(Some(&language("Rust"))).unwrap();
        let mut buffer = TextBuffer::new(BufferId::new(1).unwrap(), "(a)");
        let old_text = buffer.snapshot().clone();
        let old = lexer_tokens.clone();
        // A clone shares the tokens, whichever of the two reads first.
        let first = old.tokens(&old_text).unwrap();
        assert_eq!(first.pairs, [(0, 2)]);
        assert!(std::ptr::eq(first, lexer_tokens.tokens(&old_text).unwrap()));

        buffer.edit([(0..0, "// ")]);
        lexer_tokens.reset();
        let edited = lexer_tokens.tokens(buffer.snapshot()).unwrap();
        assert_eq!(edited.pairs, []);
        assert_eq!(edited.regions, [(0, 6, Class::Comment)]);
        assert!(std::ptr::eq(edited, lexer_tokens.tokens(buffer.snapshot()).unwrap()));
        // The clone made before the edit still has the tokens of its text.
        assert!(std::ptr::eq(first, old.tokens(&old_text).unwrap()));

        buffer.edit([(0..0, " ".repeat(MAX_BUFFER_LEN))]);
        lexer_tokens.reset();
        assert!(lexer_tokens.tokens(buffer.snapshot()).is_none());
    }
}
