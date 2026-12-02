//! Rough syntax highlighting for buffers whose language has no tree-sitter
//! grammar, using the lexers bundled by `limn`.
//!
//! The whole buffer is tokenized again for every version that is rendered:
//! limn scans a 1 MiB buffer in a few milliseconds, which is cheaper than
//! keeping resumable parser state.

use std::ops::Range;
use std::sync::LazyLock;

use clock::Global;
use language_core::CaptureId;
use language_core::HighlightId;
use language_core::HighlightMap;
use limn::Grammar;
use limn::TokenKind;
use parking_lot::Mutex;
use rope::Point;
use text::BufferSnapshot as TextBufferSnapshot;

use crate::Language;
use crate::build_highlight_map;
use crate::comment_keywords;

/// Buffers larger than this are left unhighlighted, as every edit tokenizes
/// the whole buffer.
const MAX_BUFFER_LEN: usize = 1024 * 1024;
/// Injections larger than this are left unhighlighted, as they are tokenized
/// as a whole for every chunk that is highlighted.
const MAX_INJECTION_LEN: usize = 64 * 1024;

/// Theme capture names of the limn token kinds from `Keyword` to `Deleted`,
/// in their order, followed by the comment keyword.
const CAPTURE_NAMES: [&str; 16] = [
    "keyword",
    "type",
    "constant",
    "number",
    "string",
    "string.escape",
    "comment",
    "function",
    "variable",
    "property",
    "operator",
    "punctuation",
    "title",
    "diff.plus",
    "diff.minus",
    comment_keywords::CAPTURE_NAME,
];

static HIGHLIGHT_MAP: LazyLock<HighlightMap> = LazyLock::new(|| build_highlight_map(&CAPTURE_NAMES));

/// `Plain` and `Error` tokens are not highlighted.
fn highlight_id(kind: TokenKind) -> Option<HighlightId> {
    HIGHLIGHT_MAP.get(CaptureId((kind as u32).checked_sub(1)?)).filter(|_| kind != TokenKind::Error)
}

fn comment_keyword_id() -> Option<HighlightId> {
    HIGHLIGHT_MAP.get(CaptureId(CAPTURE_NAMES.len() as u32 - 1))
}

fn find_grammar(name: &str) -> Option<&'static Grammar> {
    limn::lang::all().lookup(name).filter(|grammar| grammar.name() != "plain")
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

/// Calls `push` for every highlighted token of `source`, in order.
/// `comment_keywords` gives the keyword opening a comment its own highlight.
fn tokenize(grammar: &Grammar, source: &str, comment_keywords: bool, mut push: impl FnMut(Range<usize>, HighlightId)) {
    let comment_id = highlight_id(TokenKind::Comment);
    let keyword_id = comment_keyword_id().filter(|_| comment_keywords);
    let push_comment = |comment: Range<usize>, push: &mut dyn FnMut(Range<usize>, HighlightId)| {
        let Some(comment_id) = comment_id else {
            return;
        };
        if let Some(keyword_id) = keyword_id
            && let Some(keyword) = comment_keywords::leading_keyword(&source.as_bytes()[comment.clone()])
        {
            let keyword = comment.start + keyword.start..comment.start + keyword.end;
            comment_keywords::split(comment, keyword, |range, is_keyword| {
                push(range, if is_keyword { keyword_id } else { comment_id });
            });
        } else {
            push(comment, comment_id);
        }
    };
    // limn marks words like `TODO` anywhere in a comment as `Error` tokens:
    // they are joined back into the comment.
    let mut comment: Option<Range<usize>> = None;
    limn::each_token(source, Some(grammar), Some(limn::lang::all()), |token| {
        let (start, end) = token.span();
        if let Some(open) = &mut comment {
            if open.end == start && matches!(token.kind, TokenKind::Comment | TokenKind::Error) {
                open.end = end;
                return;
            }
            push_comment(open.clone(), &mut push);
            comment = None;
        }
        if token.kind == TokenKind::Comment {
            comment = Some(start..end);
        } else if let Some(id) = highlight_id(token.kind) {
            push(start..end, id);
        }
    });
    if let Some(comment) = comment {
        push_comment(comment, &mut push);
    }
}

#[derive(Default)]
struct Cache {
    /// Version `runs` were tokenized at, if they were.
    version: Option<Global>,
    /// Highlighted byte ranges of the whole buffer, in order.
    runs: Vec<(u32, u32, HighlightId)>,
}

pub(crate) struct FallbackHighlighter {
    grammar: &'static Grammar,
    cache: Mutex<Cache>,
}

impl FallbackHighlighter {
    /// Picks a syntax for a buffer whose language has no tree-sitter grammar,
    /// based on the file name, then the language name, then a `#!` line.
    pub(crate) fn for_buffer(
        language: Option<&Language>,
        file_name: Option<&str>,
        text: &TextBufferSnapshot,
    ) -> Option<Self> {
        if language.is_some_and(|language| language.grammar().is_some()) {
            return None;
        }
        let grammar = file_name
            .and_then(|file_name| find_grammar(file_name).or_else(|| find_grammar(file_name.rsplit_once('.')?.1)))
            .or_else(|| find_grammar(language?.name().as_ref()))
            .or_else(|| {
                let first_line_end = text.line_len(0).min(256);
                let first_line = text.text_for_range(Point::zero()..Point::new(0, first_line_end)).collect::<String>();
                find_grammar(shebang_interpreter(&first_line)?)
            })?;
        Some(Self::new(grammar))
    }

    /// Highlights with the bundled syntax of the given name or alias,
    /// regardless of the buffer's language or file.
    pub(crate) fn for_syntax_name(name: &str) -> Option<Self> {
        Some(Self::new(find_grammar(name)?))
    }

    fn new(grammar: &'static Grammar) -> Self {
        Self { grammar, cache: Mutex::default() }
    }

    pub(crate) fn syntax_name(&self) -> &'static str {
        self.grammar.name()
    }

    /// Returns highlight runs covering `range`, or `None` if the buffer cannot
    /// be highlighted at this version.
    pub(crate) fn highlight_runs(
        &self,
        text: &TextBufferSnapshot,
        range: Range<usize>,
    ) -> Option<Vec<(Range<usize>, HighlightId)>> {
        if text.len() > MAX_BUFFER_LEN {
            return None;
        }
        if range.is_empty() {
            return Some(Vec::new());
        }

        let mut cache = self.cache.lock();
        if cache.version.as_ref() != Some(text.version()) {
            // An older snapshot is not worth tokenizing the buffer back and forth.
            if cache.version.as_ref().is_some_and(|version| !text.version().observed_all(version)) {
                return None;
            }
            let source = text.text_for_range(0..text.len()).collect::<String>();
            let cache = &mut *cache;
            cache.runs.clear();
            tokenize(self.grammar, &source, true, |range, id| {
                cache.runs.push((range.start as u32, range.end as u32, id));
            });
            cache.version = Some(text.version().clone());
        }

        let first = cache.runs.partition_point(|(_, end, _)| *end as usize <= range.start);
        Some(
            cache.runs[first..]
                .iter()
                .take_while(|(start, ..)| (*start as usize) < range.end)
                .map(|&(start, end, id)| ((start as usize).max(range.start)..(end as usize).min(range.end), id))
                .collect(),
        )
    }
}

/// Highlights the part of an injection (e.g. a Markdown code block) that lies
/// in `range`, for an injected language without a tree-sitter grammar. The
/// syntax is looked up by the injection's language name. The whole injection
/// is tokenized every time, so this is only meant for injections of moderate
/// size.
pub(crate) fn highlight_injection(
    language_name: &str,
    text: &TextBufferSnapshot,
    content_range: Range<usize>,
    range: Range<usize>,
) -> Vec<(Range<usize>, HighlightId)> {
    let mut runs = Vec::new();
    if content_range.len() > MAX_INJECTION_LEN {
        return runs;
    }
    let Some(grammar) = find_grammar(language_name) else {
        return runs;
    };
    let range = range.start.max(content_range.start)..range.end.min(content_range.end);
    if range.is_empty() {
        return runs;
    }

    let source = text.text_for_range(content_range.clone()).collect::<String>();
    // The host splits comment keywords in the merged runs.
    tokenize(grammar, &source, false, |run, id| {
        let run = (content_range.start + run.start).max(range.start)..(content_range.start + run.end).min(range.end);
        if !run.is_empty() {
            runs.push((run, id));
        }
    });
    runs
}

#[cfg(test)]
mod tests {
    use text::Buffer as TextBuffer;
    use text::BufferId;
    use text::BufferSnapshot as TextBufferSnapshot;
    use theme::SyntaxTheme;

    use super::FallbackHighlighter;
    use super::Language;
    use super::Range;
    use super::TokenKind;
    use super::highlight_id;
    use super::highlight_injection;
    use super::shebang_interpreter;

    fn theme() -> &'static SyntaxTheme {
        theme::theme().syntax()
    }

    fn highlighted(
        highlighter: &FallbackHighlighter,
        text: &TextBufferSnapshot,
        theme: &SyntaxTheme,
    ) -> Vec<(String, String)> {
        highlighter
            .highlight_runs(text, 0..text.len())
            .unwrap()
            .into_iter()
            .map(|(range, id)| (text.text_for_range(range).collect(), theme.get_capture_name(id).unwrap().to_owned()))
            .collect()
    }

    #[test]
    fn token_kinds_map_to_captures() {
        let theme = theme();
        let name = |kind| theme.get_capture_name(highlight_id(kind)?);
        assert_eq!(name(TokenKind::Plain), None);
        assert_eq!(name(TokenKind::Keyword), Some("keyword"));
        assert_eq!(name(TokenKind::Comment), Some("comment"));
        assert_eq!(name(TokenKind::Punctuation), Some("punctuation"));
        assert_eq!(name(TokenKind::Error), None);
    }

    #[test]
    fn highlights_c_and_tracks_edits() {
        let theme = theme();
        let mut buffer = TextBuffer::new(BufferId::new(1).unwrap(), "int main() {\n    return 0; // done\n}\n");
        let highlighter = FallbackHighlighter::for_buffer(None, Some("main.c"), buffer.snapshot()).unwrap();
        assert_eq!(highlighter.syntax_name(), "c");

        let runs = highlighted(&highlighter, buffer.snapshot(), theme);
        assert!(runs.contains(&("int".into(), "type".into())), "{runs:?}");
        assert!(runs.contains(&("return".into(), "keyword".into())), "{runs:?}");
        assert!(runs.contains(&("0".into(), "number".into())), "{runs:?}");
        assert!(runs.contains(&("// done".into(), "comment".into())), "{runs:?}");

        // Opening a block comment turns the following lines into a comment.
        let old = buffer.snapshot().clone();
        buffer.edit([(0..0, "/*\n")]);
        let runs = highlighted(&highlighter, buffer.snapshot(), theme);
        assert_eq!(runs, [("/*\nint main() {\n    return 0; // done\n}\n".into(), "comment".into())]);
        // A snapshot older than the tokenized one is not highlighted.
        assert_eq!(highlighter.highlight_runs(&old, 0..old.len()), None);

        buffer.undo();
        let runs = highlighted(&highlighter, buffer.snapshot(), theme);
        assert!(runs.contains(&("return".into(), "keyword".into())), "{runs:?}");
    }

    #[test]
    fn highlight_runs_are_clipped_to_the_range() {
        let source = "int a; /* b */ int c;\n";
        let buffer = TextBuffer::new(BufferId::new(1).unwrap(), source);
        let highlighter = FallbackHighlighter::for_buffer(None, Some("main.c"), buffer.snapshot()).unwrap();
        let comment = source.find("/*").unwrap();
        let runs = highlighter.highlight_runs(buffer.snapshot(), comment + 3..comment + 5).unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].0, comment + 3..comment + 5);
        assert_eq!(highlighter.highlight_runs(buffer.snapshot(), 3..3), Some(Vec::new()));
    }

    #[test]
    fn highlights_comment_keywords() {
        let theme = theme();
        let source = "# TODO: pin\nname = \"TODO\" # TODO\n# see TODO\n/* TODO a */ x = 1 /* TODO b */\n";
        let buffer = TextBuffer::new(BufferId::new(1).unwrap(), source);
        let highlighter = FallbackHighlighter::for_buffer(None, Some("main.tf"), buffer.snapshot()).unwrap();
        let runs = highlighted(&highlighter, buffer.snapshot(), theme);
        let keywords = runs.iter().filter(|(_, capture)| capture == "comment.todo").count();
        assert_eq!(keywords, 4, "{runs:?}");
        assert!(runs.contains(&("# ".into(), "comment".into())), "{runs:?}");
        assert!(runs.contains(&(": pin".into(), "comment".into())), "{runs:?}");
        assert!(runs.contains(&("# see TODO".into(), "comment".into())), "{runs:?}");
        assert!(runs.contains(&("\"TODO\"".into(), "string".into())), "{runs:?}");
        assert!(runs.contains(&("/* ".into(), "comment".into())), "{runs:?}");
        assert!(runs.contains(&(" b */".into(), "comment".into())), "{runs:?}");
    }

    #[test]
    fn highlights_regex_query() {
        let theme = theme();
        let buffer = TextBuffer::new(BufferId::new(1).unwrap(), r"^fn\s+(\w+)\(.*$");
        let highlighter = FallbackHighlighter::for_syntax_name("regex").unwrap();
        let runs = highlighted(&highlighter, buffer.snapshot(), theme);
        assert!(runs.contains(&("^".into(), "operator".into())), "{runs:?}");
        assert!(runs.contains(&(r"\s".into(), "string.escape".into())), "{runs:?}");
        assert!(FallbackHighlighter::for_syntax_name("no-such-syntax").is_none());
    }

    #[test]
    fn highlights_multiline_toml_inline_table() {
        let theme = theme();
        let source = "a = {\n  version = \"1\", # c\n  b = [\n    \"x\",\n  ],\n}\nk = 1\n";
        let buffer = TextBuffer::new(BufferId::new(1).unwrap(), source);
        let highlighter = FallbackHighlighter::for_buffer(None, Some("Cargo.toml"), buffer.snapshot()).unwrap();
        let runs = highlighted(&highlighter, buffer.snapshot(), theme);
        assert!(runs.contains(&("version".into(), "property".into())), "{runs:?}");
        assert!(runs.contains(&("\"1\"".into(), "string".into())), "{runs:?}");
        assert!(runs.contains(&("# c".into(), "comment".into())), "{runs:?}");
        assert!(runs.contains(&("}".into(), "punctuation".into())), "{runs:?}");
        assert!(runs.contains(&("k".into(), "property".into())), "{runs:?}");
    }

    #[test]
    fn highlights_injection() {
        let theme = theme();
        let source = "# q\n```sql\nSELECT 1 -- TODO\nFROM t;\n```\n";
        let buffer = TextBuffer::new(BufferId::new(1).unwrap(), source);
        let text = buffer.snapshot();
        let content_start = source.find("SELECT").unwrap();
        let content_range = content_start..source.rfind("```").unwrap();
        let from_row = source.find("FROM").unwrap();
        let runs = |range: Range<usize>| {
            highlight_injection("sql", text, content_range.clone(), range)
                .into_iter()
                .map(|(range, id)| (source[range].to_string(), theme.get_capture_name(id).unwrap().to_owned()))
                .collect::<Vec<_>>()
        };

        let all = runs(0..source.len());
        assert!(all.contains(&("SELECT".into(), "keyword".into())), "{all:?}");
        assert!(all.contains(&("FROM".into(), "keyword".into())), "{all:?}");
        // Comment keywords are left to the host.
        assert!(all.contains(&("-- TODO".into(), "comment".into())), "{all:?}");
        // Only the requested range is returned, even though the whole
        // injection is tokenized.
        let tail = runs(from_row..source.len());
        assert!(tail.iter().all(|(text, _)| text != "SELECT"), "{tail:?}");
        assert!(tail.contains(&("FROM".into(), "keyword".into())), "{tail:?}");
        let middle = runs(content_start + 2..content_start + 4);
        assert_eq!(middle, [("LE".into(), "keyword".into())]);
        assert!(highlight_injection("no-such-language", text, content_range, 0..source.len()).is_empty());
    }

    #[test]
    fn syntax_selection() {
        let text = |text: &str| TextBuffer::new(BufferId::new(1).unwrap(), text).snapshot().clone();
        let syntax = |file_name: Option<&str>, language: Option<&str>, first_line: &str| {
            let language = language.map(|name| {
                Language::new(
                    language_core::LanguageConfig {
                        name: language_core::LanguageName::new(name),
                        ..Default::default()
                    },
                    None,
                )
            });
            FallbackHighlighter::for_buffer(language.as_ref(), file_name, &text(first_line))
                .map(|highlighter| highlighter.syntax_name())
        };
        assert_eq!(syntax(Some("Cargo.toml"), None, ""), Some("toml"));
        assert_eq!(syntax(Some("Dockerfile"), None, ""), Some("docker"));
        assert_eq!(syntax(Some("app.lua"), None, ""), Some("lua"));
        assert_eq!(syntax(None, Some("C++"), ""), Some("cpp"));
        assert_eq!(syntax(None, Some("SQL"), ""), Some("sql"));
        assert_eq!(syntax(Some("run"), None, "#!/usr/bin/env ruby"), Some("rb"));
        assert_eq!(syntax(Some("notes.txt"), None, "hello"), None);
        assert_eq!(syntax(Some("notes.txt"), Some("Plain Text"), "hello"), None);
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
}
