//! A syntax lexer driven by grammar files (`grammars/*.toml`, format in `spec/lexer.md`): a stack
//! of modes, each an ordered rule list where the first match wins.

mod compile;
mod scan;
mod words;

use std::sync::LazyLock;

use serde::Deserialize;

use crate::scan::ScanFn;
use crate::words::Words;

/// What kind of text a token is, whatever its highlight.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Class {
    #[default]
    Code,
    String,
    Comment,
    /// Prose in a markup language: Markdown text, the text between tags.
    Text,
}

/// A bracket and the index of its pair in the grammar's `brackets`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bracket {
    Open(u8),
    Close(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub start: usize,
    pub end: usize,
    /// Index into [`Grammar::captures`].
    pub capture: Option<u8>,
    pub class: Class,
    pub bracket: Option<Bracket>,
    /// A name where it is defined (`fn name`), as far as the grammar's `defines` words tell.
    pub definition: bool,
}

pub struct Grammar {
    name: Box<str>,
    aliases: Vec<Box<str>>,
    /// The first mode is the one a source starts in.
    modes: Vec<Mode>,
    words: Vec<Words>,
}

struct Mode {
    class: Class,
    /// Capture of the text between rule matches.
    capture: Option<u8>,
    /// Counts brackets and pops when the one that opened it closes: the
    /// pushing token if that is a bracket, or else the first one after it.
    balanced: bool,
    rules: Vec<Rule>,
    /// For each byte, the index in `candidates` of the rules a token starting
    /// with it can match, or `NO_CANDIDATES`.
    dispatch: [u8; 256],
    candidates: Vec<Box<[Candidate]>>,
}

const NO_CANDIDATES: u8 = u8::MAX;

#[derive(Clone, PartialEq, Eq)]
struct Candidate {
    rule: usize,
    /// The literal to match, for a literal rule.
    literal: Box<[u8]>,
}

struct Rule {
    matcher: Matcher,
    /// The token must be followed by one of these, which are not part of it.
    peek: Vec<Box<[u8]>>,
    capture: Option<u8>,
    class: Class,
    /// Only whitespace comes before the token on its line.
    line_start: bool,
    /// The token runs to the end of the line.
    line: bool,
    /// The match only acts: nothing is consumed or reported.
    keep: bool,
    bracket: Option<Bracket>,
    action: Action,
    embed: Option<Embed>,
}

/// Text after a rule's token that another grammar lexes.
enum Embed {
    /// The named grammar, up to the first of `until` in any ASCII case, which is left to this grammar.
    Grammar { name: Box<str>, until: Box<[u8]> },
    /// A Markdown code fence: the token is the opening line, which names the
    /// grammar, and the closing line gets the rule's capture too.
    Fence,
}

enum Matcher {
    Literal,
    /// Index into `Grammar::words`.
    Word(usize),
    Scan(ScanFn),
}

#[derive(Clone, Copy)]
enum Action {
    Stay,
    Push(usize),
    /// Replaces the current mode.
    Set(usize),
    Pop,
}

/// The last token a rule matched, which classifies the word after it.
#[derive(Clone, Copy, Default)]
struct Previous {
    start: usize,
    end: usize,
    is_word: bool,
}

impl Grammar {
    pub fn name(&self) -> &str {
        &self.name
    }

    fn is_named(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name) || self.aliases.iter().any(|alias| alias.eq_ignore_ascii_case(name))
    }

    /// `regions` gets each part another grammar lexed, after its tokens. Uncaptured code
    /// (whitespace, unknown characters) is left out, so a gap between tokens is plain code.
    pub fn lex_regions(
        &self,
        source: &str,
        sink: &mut dyn FnMut(Token),
        regions: &mut dyn FnMut(usize, usize, &'static Self),
    ) {
        self.lex_bytes(source.as_bytes(), 0, sink, regions);
    }

    /// Lexes `source`, which starts at `offset` of the whole text.
    fn lex_bytes(
        &self,
        source: &[u8],
        offset: usize,
        sink: &mut dyn FnMut(Token),
        regions: &mut dyn FnMut(usize, usize, &'static Self),
    ) {
        let emit = |sink: &mut dyn FnMut(Token), start: usize, end: usize, capture, class, bracket, definition| {
            sink(Token { start: offset + start, end: offset + end, capture, class, bracket, definition });
        };
        // The modes below the current one, with their bracket depth.
        let mut stack = Vec::<(usize, u32)>::new();
        let mut mode_ix = 0;
        let mut depth = 0_u32;
        let mut previous = Previous::default();
        let mut run_start = 0;
        let mut at = 0;
        while at < source.len() {
            let mode = &self.modes[mode_ix];
            let candidates = mode.dispatch[usize::from(source[at])];
            let matched = if candidates == NO_CANDIDATES {
                None
            } else {
                self.match_at(mode, &mode.candidates[usize::from(candidates)], source, at, previous)
            };
            let Some((rule, end, capture, definition)) = matched else {
                at += 1;
                continue;
            };
            if run_start < at && (mode.capture.is_some() || mode.class != Class::Code) {
                emit(sink, run_start, at, mode.capture, mode.class, None, false);
            }
            if !rule.keep {
                if capture.is_some() || rule.class != Class::Code || rule.bracket.is_some() || definition {
                    emit(sink, at, end, capture, rule.class, rule.bracket, definition);
                }
                previous = Previous { start: at, end, is_word: matches!(rule.matcher, Matcher::Word(_)) };
                let token_start = at;
                at = end;
                if let Some(embed) = &rule.embed {
                    // `close` is the fence's closing line.
                    let (name, region, close) = match embed {
                        Embed::Grammar { name, until } => {
                            let region_end = scan::find_ignore_case(source, at, until).unwrap_or(source.len());
                            (&**name, at..region_end, region_end..region_end)
                        }
                        Embed::Fence => {
                            let fence = scan::fence(source, token_start, end);
                            (fence.name, fence.content, fence.close)
                        }
                    };
                    if let Some(child) = grammar(name)
                        && region.start < region.end
                    {
                        child.lex_bytes(&source[region.clone()], offset + region.start, sink, regions);
                        regions(offset + region.start, offset + region.end, child);
                    }
                    if close.start < close.end {
                        emit(sink, close.start, close.end, capture, rule.class, None, false);
                    }
                    let resume = close.end;
                    at = resume;
                    previous = Previous::default();
                }
            }
            run_start = at;

            let mut action = rule.action;
            if mode.balanced {
                match rule.bracket {
                    Some(Bracket::Open(_)) => depth += 1,
                    Some(Bracket::Close(_)) => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            action = Action::Pop;
                        }
                    }
                    None => {}
                }
            }
            let opens = u32::from(matches!(rule.bracket, Some(Bracket::Open(_))));
            match action {
                Action::Stay => {}
                Action::Push(mode) => {
                    stack.push((mode_ix, depth));
                    (mode_ix, depth) = (mode, opens);
                }
                Action::Set(mode) => (mode_ix, depth) = (mode, opens),
                // A pop with nothing below stays in the first mode.
                Action::Pop => (mode_ix, depth) = stack.pop().unwrap_or_default(),
            }
        }
        let mode = &self.modes[mode_ix];
        if run_start < at && (mode.capture.is_some() || mode.class != Class::Code) {
            emit(sink, run_start, at.min(source.len()), mode.capture, mode.class, None, false);
        }
    }

    /// The first candidate rule matching at `start`, with the token's end and capture, and whether it is a
    /// name being defined.
    fn match_at<'a>(
        &self,
        mode: &'a Mode,
        candidates: &[Candidate],
        source: &[u8],
        start: usize,
        previous: Previous,
    ) -> Option<(&'a Rule, usize, Option<u8>, bool)> {
        for candidate in candidates {
            let rule = &mode.rules[candidate.rule];
            if rule.line_start
                && !source[..start]
                    .iter()
                    .rev()
                    .take_while(|&&byte| byte != b'\n')
                    .all(|&byte| matches!(byte, b' ' | b'\t'))
            {
                continue;
            }
            let mut definition = false;
            let (mut end, capture) = match rule.matcher {
                Matcher::Literal => {
                    if !source[start..].starts_with(&candidate.literal) {
                        continue;
                    }
                    (start + candidate.literal.len(), rule.capture)
                }
                Matcher::Word(words) => {
                    let words = &self.words[words];
                    let (end, capture) = words.classify(source, start, previous);
                    definition = words.is_definition(source, start, end, previous);
                    (end, capture)
                }
                Matcher::Scan(scan) => match scan(source, start) {
                    Some(end) => (end, rule.capture),
                    None => continue,
                },
            };
            if !rule.peek.is_empty() && !rule.peek.iter().any(|peek| source[end..].starts_with(peek)) {
                continue;
            }
            if rule.line {
                end += source[end..].iter().position(|&byte| byte == b'\n').unwrap_or(source.len() - end);
            }
            return Some((rule, end, capture, definition));
        }
        None
    }
}

const SOURCES: &[&str] = &[
    include_str!("grammars/bash.toml"),
    include_str!("grammars/c.toml"),
    include_str!("grammars/cpp.toml"),
    include_str!("grammars/css.toml"),
    include_str!("grammars/csv.toml"),
    include_str!("grammars/diff.toml"),
    include_str!("grammars/dockerfile.toml"),
    include_str!("grammars/fish.toml"),
    include_str!("grammars/go.toml"),
    include_str!("grammars/hcl.toml"),
    include_str!("grammars/html.toml"),
    include_str!("grammars/ini.toml"),
    include_str!("grammars/java.toml"),
    include_str!("grammars/javascript.toml"),
    include_str!("grammars/json.toml"),
    include_str!("grammars/kotlin.toml"),
    include_str!("grammars/log.toml"),
    include_str!("grammars/lua.toml"),
    include_str!("grammars/makefile.toml"),
    include_str!("grammars/markdown.toml"),
    include_str!("grammars/python.toml"),
    include_str!("grammars/regex.toml"),
    include_str!("grammars/ruby.toml"),
    include_str!("grammars/rust.toml"),
    include_str!("grammars/sql.toml"),
    include_str!("grammars/swift.toml"),
    include_str!("grammars/toml.toml"),
    include_str!("grammars/typescript.toml"),
    include_str!("grammars/xml.toml"),
    include_str!("grammars/yaml.toml"),
    include_str!("grammars/zig.toml"),
];

static GRAMMARS: LazyLock<Vec<Grammar>> =
    LazyLock::new(|| compile::compile_all(SOURCES).unwrap_or_else(|error| panic!("bundled grammar: {error:#}")));

/// Theme capture names of the bundled grammars, indexed by [`Token::capture`]: all grammars share them.
pub fn captures() -> Vec<&'static str> {
    LazyLock::force(&GRAMMARS);
    compile::captures()
}

/// The bundled grammars.
pub fn grammars() -> &'static [Grammar] {
    &GRAMMARS
}

/// The bundled grammar with this name or alias, ignoring ASCII case.
pub fn grammar(name: &str) -> Option<&'static Grammar> {
    GRAMMARS.iter().find(|grammar| grammar.is_named(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRAMMAR: &str = r##"
        name = "Test"
        aliases = ["tst"]
        brackets = ["()", "{}"]
        bracket_capture = "bracket"

        [words.ident]
        table = { keyword = "let" }

        [mode.main]
        rules = [
            { lit = "#", capture = "comment", class = "comment", line = true },
            { lit = '"', capture = "string", push = "string" },
            { lit = "$", peek = "{", capture = "special", push = "interpolation" },
            { word = "ident" },
            { scan = "number", capture = "number" },
            { lit = ["==", "="], capture = "operator" },
        ]

        [mode.string]
        class = "string"
        capture = "string"
        rules = [
            { scan = "escape", capture = "escape" },
            { lit = "$", peek = "{", capture = "special", push = "interpolation" },
            { lit = '"', capture = "string", pop = true },
        ]

        [mode.interpolation]
        balanced = true
        rules = [{ word = "ident" }]
    "##;

    fn compile(source: &str) -> Result<Grammar, exception::Exception> {
        Ok(compile::compile_all(&[source])?.remove(0))
    }

    #[test]
    fn compile_error_stacks_grammar_mode_and_rule() {
        let error = compile(
            r#"
            name = "Bad"
            [mode.main]
            rules = [{ lit = "a" }, { lit = "b", push = "nope" }]
        "#,
        )
        .err()
        .unwrap();
        assert_eq!(error.message, "grammar `Bad`");
        let stack = error.to_string();
        assert!(stack.contains("\n1: ERROR mode `main`, rule 2 at crates/lexer/"), "{stack}");
        assert!(stack.contains("\n2: ERROR unknown mode `nope` at crates/lexer/"), "{stack}");
    }

    fn lexed<'a, 'b>(grammar: &'b Grammar, source: &'a str) -> Vec<(&'a str, &'b str)> {
        let mut tokens = Vec::new();
        grammar.lex_regions(
            source,
            &mut |token| {
                let capture = token.capture.map_or("", |capture| captures()[usize::from(capture)]);
                tokens.push((&source[token.start..token.end], capture));
            },
            &mut |_, _, _| {},
        );
        tokens
    }

    #[test]
    fn grammar_is_named() {
        let grammar = compile(GRAMMAR).unwrap();
        assert_eq!(grammar.name(), "Test");
        assert!(grammar.is_named("test") && grammar.is_named("TST") && !grammar.is_named("other"));
        assert!(captures().contains(&"keyword"));
        compile("name = 1").err().unwrap();
    }

    #[test]
    fn lex_follows_modes() {
        let grammar = compile(GRAMMAR).unwrap();
        assert_eq!(
            lexed(&grammar, "let a == \"x\\n${b}y\" # c\n1"),
            [
                ("let", "keyword"),
                ("==", "operator"),
                ("\"", "string"),
                ("x", "string"),
                ("\\n", "escape"),
                ("$", "special"),
                ("{", "bracket"),
                ("}", "bracket"),
                ("y", "string"),
                ("\"", "string"),
                ("# c", "comment"),
                ("1", "number"),
            ]
        );
        // A `$` without `{` is not special, and an open string runs to the end.
        assert_eq!(lexed(&grammar, "$ \"a$"), [("\"", "string"), ("a$", "string")]);
        assert_eq!(lexed(&grammar, ""), []);
    }

    #[test]
    fn lex_reports_class_and_brackets() {
        let grammar = compile(GRAMMAR).unwrap();
        let mut tokens = Vec::new();
        grammar.lex_regions(
            "({ \"(\" } # )",
            &mut |token| tokens.push((token.start, token.class, token.bracket)),
            &mut |_, _, _| {},
        );
        assert_eq!(
            tokens,
            [
                (0, Class::Code, Some(Bracket::Open(0))),
                (1, Class::Code, Some(Bracket::Open(1))),
                (3, Class::String, None),
                (4, Class::String, None),
                (5, Class::String, None),
                (7, Class::Code, Some(Bracket::Close(1))),
                (9, Class::Comment, None),
            ]
        );
    }

    #[test]
    fn balanced_mode_pops_at_its_closing_bracket() {
        let grammar = compile(GRAMMAR).unwrap();
        // The nested braces stay in the interpolation, and `let` after it is a keyword again.
        assert_eq!(
            lexed(&grammar, "${{let}} let"),
            [
                ("$", "special"),
                ("{", "bracket"),
                ("{", "bracket"),
                ("let", "keyword"),
                ("}", "bracket"),
                ("}", "bracket"),
                ("let", "keyword")
            ]
        );
        // A stray pop is ignored.
        assert_eq!(lexed(&grammar, "} 1"), [("}", "bracket"), ("1", "number")]);
    }

    #[test]
    fn match_at_takes_the_first_matching_candidate() {
        let grammar = compile(GRAMMAR).unwrap();
        let mode = &grammar.modes[0];
        let candidates = &mode.candidates[usize::from(mode.dispatch[usize::from(b'=')])];
        let (_, end, ..) = grammar.match_at(mode, candidates, b"== 1", 0, Previous::default()).unwrap();
        assert_eq!(end, 2);
        let (_, end, ..) = grammar.match_at(mode, candidates, b"=1", 0, Previous::default()).unwrap();
        assert_eq!(end, 1);
        let candidates = &mode.candidates[usize::from(mode.dispatch[usize::from(b'$')])];
        assert!(grammar.match_at(mode, candidates, b"$x", 0, Previous::default()).is_none());
    }

    const HOST: &str = r#"
        name = "Host"
        [words.name]
        default = "tag"
        [mode.main]
        class = "text"
        rules = [
            { lit = "<", capture = "bracket", push = "tag" },
            { lit = ["```", "~~~"], line_start = true, line = true, capture = "fence", embed = "@fence" },
        ]
        [mode.tag]
        rules = [
            { word = "name" },
            { lit = "!>", capture = "bracket", pop = true, embed = "json", until = "</X" },
            { lit = ">", capture = "bracket", set = "inner" },
        ]
        [mode.inner]
        capture = "inner"
        rules = [{ lit = ";", pop = true }]
    "#;

    #[test]
    fn set_replaces_the_mode() {
        let grammar = compile(HOST).unwrap();
        // `;` pops `inner` back to `main`, not to `tag`.
        assert_eq!(
            lexed(&grammar, "<a>b;c<"),
            [("<", "bracket"), ("a", "tag"), (">", "bracket"), ("b", "inner"), ("c", ""), ("<", "bracket")]
        );
    }

    #[test]
    fn text_between_rules_is_reported_by_class() {
        let grammar = compile(HOST).unwrap();
        let mut classes = Vec::new();
        grammar.lex_regions("ab<c", &mut |token| classes.push((token.start, token.class)), &mut |_, _, _| {});
        assert_eq!(classes, [(0, Class::Text), (2, Class::Code), (3, Class::Code)]);
    }

    #[test]
    fn embeds_a_grammar_until_its_end() {
        let grammar = compile(HOST).unwrap();
        let source = "<a!>[true]</x>t";
        let mut regions = Vec::new();
        let mut tokens = Vec::new();
        grammar.lex_regions(
            source,
            &mut |token| tokens.push(&source[token.start..token.end]),
            &mut |start, end, child| {
                regions.push((&source[start..end], child.name()));
            },
        );
        assert_eq!(regions, [("[true]", "json")]);
        assert_eq!(tokens, ["<", "a", "!>", "[", "true", "]", "<", "x", ">", "t"]);
        // Without the end, the rest is the embedded grammar's.
        assert_eq!(lexed(&grammar, "<a!>1")[3], ("1", "number"));
    }

    #[test]
    fn embeds_a_fence_by_its_name() {
        let grammar = compile(HOST).unwrap();
        assert_eq!(
            lexed(&grammar, "a\n```json x\n1\n```\nb"),
            [("a\n", ""), ("```json x", "fence"), ("1", "number"), ("```", "fence"), ("\nb", "")]
        );
        // An unknown name leaves the content alone.
        assert_eq!(lexed(&grammar, "~~~nope\n1\n~~~"), [("~~~nope", "fence"), ("~~~", "fence")]);
    }

    #[test]
    fn bundled_grammars_load() {
        assert!(!grammars().is_empty());
        assert!(grammars().is_sorted_by_key(Grammar::name));
        assert_eq!(grammar("Rust").unwrap().name(), "rust");
        assert_eq!(grammar("rs").unwrap().name(), "rust");
        assert_eq!(grammar("TypeScript").unwrap().name(), "typescript");
        assert_eq!(grammar("TSX").unwrap().name(), "javascript");
        assert!(grammar("nope").is_none());
    }
}
