//! A syntax lexer driven by grammar files (`grammars/*.toml`, format in
//! `spec/lexer.md`). A grammar is a stack of modes; each mode is an ordered
//! list of rules, and the first rule matching at an offset wins.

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

    /// Calls `sink` with the tokens of `source` in order. Code without a
    /// capture (whitespace, unknown characters) is left out, so a gap between
    /// tokens is plain code.
    pub fn lex(&self, source: &str, mut sink: impl FnMut(Token)) {
        self.lex_regions(source, &mut sink, &mut |_, _, _| {});
    }

    /// Like [`Self::lex`], and calls `regions` with the start, end and
    /// grammar of each part another grammar lexed, after that part's tokens.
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
    include_str!("grammars/diff.toml"),
    include_str!("grammars/dockerfile.toml"),
    include_str!("grammars/go.toml"),
    include_str!("grammars/hcl.toml"),
    include_str!("grammars/html.toml"),
    include_str!("grammars/ini.toml"),
    include_str!("grammars/java.toml"),
    include_str!("grammars/javascript.toml"),
    include_str!("grammars/json.toml"),
    include_str!("grammars/kotlin.toml"),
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

    fn lexed<'a, 'b>(grammar: &'b Grammar, source: &'a str) -> Vec<(&'a str, &'b str)> {
        let mut tokens = Vec::new();
        grammar.lex(source, |token| {
            let capture = token.capture.map_or("", |capture| captures()[usize::from(capture)]);
            tokens.push((&source[token.start..token.end], capture));
        });
        tokens
    }

    #[test]
    fn grammar_is_named() {
        let grammar = compile::compile(GRAMMAR).unwrap();
        assert_eq!(grammar.name(), "Test");
        assert!(grammar.is_named("test") && grammar.is_named("TST") && !grammar.is_named("other"));
        assert!(captures().contains(&"keyword"));
        compile::compile("name = 1").err().unwrap();
    }

    #[test]
    fn lex_follows_modes() {
        let grammar = compile::compile(GRAMMAR).unwrap();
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
        let grammar = compile::compile(GRAMMAR).unwrap();
        let mut tokens = Vec::new();
        grammar.lex("({ \"(\" } # )", |token| tokens.push((token.start, token.class, token.bracket)));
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
        let grammar = compile::compile(GRAMMAR).unwrap();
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
        let grammar = compile::compile(GRAMMAR).unwrap();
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
        let grammar = compile::compile(HOST).unwrap();
        // `;` pops `inner` back to `main`, not to `tag`.
        assert_eq!(
            lexed(&grammar, "<a>b;c<"),
            [("<", "bracket"), ("a", "tag"), (">", "bracket"), ("b", "inner"), ("c", ""), ("<", "bracket")]
        );
    }

    #[test]
    fn text_between_rules_is_reported_by_class() {
        let grammar = compile::compile(HOST).unwrap();
        let mut classes = Vec::new();
        grammar.lex("ab<c", |token| classes.push((token.start, token.class)));
        assert_eq!(classes, [(0, Class::Text), (2, Class::Code), (3, Class::Code)]);
    }

    #[test]
    fn embeds_a_grammar_until_its_end() {
        let grammar = compile::compile(HOST).unwrap();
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
        let grammar = compile::compile(HOST).unwrap();
        assert_eq!(
            lexed(&grammar, "a\n```json x\n1\n```\nb"),
            [("a\n", ""), ("```json x", "fence"), ("1", "number"), ("```", "fence"), ("\nb", "")]
        );
        // An unknown name leaves the content alone.
        assert_eq!(lexed(&grammar, "~~~nope\n1\n~~~"), [("~~~nope", "fence"), ("~~~", "fence")]);
    }

    #[test]
    fn typescript_is_javascript_without_jsx() {
        let tsx = lexed(grammar("tsx").unwrap(), "const a = <p className=\"x\">hi {b}</p>;");
        for token in [("<", "punctuation.bracket"), ("p", "tag"), ("className", "attribute"), ("hi ", "")] {
            assert!(tsx.contains(&token), "{token:?}: {tsx:?}");
        }
        assert!(tsx.contains(&("b", "variable")) && tsx.ends_with(&[(";", "punctuation.delimiter")]), "{tsx:?}");
        let ts = lexed(grammar("ts").unwrap(), "const a = <T>(x: T) => x;");
        assert!(ts.contains(&("<", "operator")) && ts.contains(&("T", "type")), "{ts:?}");
        assert_eq!(grammar("TypeScript").unwrap().name(), "typescript");
        assert_eq!(grammar("TSX").unwrap().name(), "javascript");
    }

    /// Asserts that lexing `source` with the named grammar gives each of the tokens.
    fn assert_lexed(name: &str, source: &str, expected: &[(&str, &str)]) {
        let tokens = lexed(grammar(name).unwrap(), source);
        for token in expected {
            assert!(tokens.contains(token), "{name}: {token:?} not in {tokens:?}");
        }
    }

    #[test]
    fn markup_grammars() {
        assert_lexed(
            "html",
            "<p class=\"a\">x &amp; y</p><style>b { color: red; }</style><script>let a = 1;</script><!-- c -->",
            &[
                ("p", "tag"),
                ("class", "attribute"),
                ("amp", "string.special"),
                ("color", "property"),
                ("let", "keyword.declaration"),
                ("script", "tag"),
                ("<!--", "comment"),
            ],
        );
        assert_lexed(
            "xml",
            "<?xml version=\"1\"?><a:b><![CDATA[x]]></a:b>",
            &[("xml", "tag"), ("a:b", "tag"), ("x", "string")],
        );
        assert_lexed(
            "markdown",
            "# Title\n\n- *em* **strong** `code` [text](uri)\n1. x\n```rust\nfn f() {}\n```\n",
            &[
                ("# Title", "title"),
                ("- ", "punctuation.list_marker"),
                ("*em*", "emphasis"),
                ("**strong**", "emphasis.strong"),
                ("`code`", "text.literal"),
                ("text", "link_text"),
                ("uri", "link_uri"),
                ("1", "punctuation.list_marker"),
                ("```rust", "punctuation.embedded"),
                ("fn", "keyword"),
            ],
        );
        assert_lexed(
            "css",
            "@media (min-width: 1px) { a.b:hover { color: #fff; } }",
            &[
                ("media", "keyword"),
                ("min-width", "property"),
                ("a", "tag"),
                ("b", "selector.class"),
                ("hover", "selector.pseudo"),
                ("color", "property"),
            ],
        );
    }

    #[test]
    fn config_grammars() {
        assert_lexed(
            "yaml",
            "a: b c # d\n- e: |\n    f\n  g: true",
            &[
                ("a", "property"),
                ("b", "string"),
                ("# d", "comment"),
                ("|\n    f", "string"),
                ("g", "property"),
                ("true", "boolean"),
            ],
        );
        assert_lexed(
            "ini",
            "; c\n[core]\nname = 1",
            &[("; c", "comment"), ("core", "title"), ("name ", "property"), ("1", "number")],
        );
        assert_lexed("diff", "--- a\n+b\n-c\n d", &[("--- a", "title"), ("+b", "diff.plus"), ("-c", "diff.minus")]);
        assert_lexed(
            "hcl",
            "resource \"a\" { b = var.c }",
            &[("resource", "keyword"), ("b", "property"), ("var", "variable.special")],
        );
        assert_lexed(
            "dockerfile",
            "FROM a AS b\nRUN x && y",
            &[("FROM", "keyword"), ("AS", "keyword"), ("RUN", "keyword")],
        );
        assert_lexed(
            "makefile",
            "CC := x\nall: a\n\t$(CC) $@",
            &[("CC", "variable"), ("all", "function"), ("$@", "variable.special")],
        );
        assert_lexed("regex", r"^a\d+[b-c]$", &[("^", "operator"), (r"\d", "string.escape"), ("b-c", "string")]);
    }

    #[test]
    fn code_grammars() {
        assert_lexed(
            "bash",
            "f() { local a=\"$1 ${b}\"; } # c\ncat <<E\nx\nE\n",
            &[
                ("f", "function"),
                ("local", "keyword"),
                ("a", "variable"),
                ("1", "variable.special"),
                ("b", "variable"),
                ("# c", "comment"),
                ("<<E\nx\nE", "string"),
            ],
        );
        assert_lexed(
            "c",
            "#include <a.h>\nint f(void) { return 'x'; } // c",
            &[
                ("include", "keyword"),
                ("a.h", "string"),
                ("int", "type"),
                ("f", "function"),
                ("return", "keyword"),
                ("// c", "comment"),
            ],
        );
        assert_lexed("cpp", "class A : public B {};", &[("class", "keyword"), ("A", "type"), ("public", "keyword")]);
        for (name, keyword) in [("java", "implements"), ("kotlin", "fun"), ("swift", "func"), ("zig", "comptime")] {
            assert_lexed(name, &format!("{keyword} x"), &[(keyword, "keyword")]);
        }
        assert_lexed("lua", "local a = f(1) -- c", &[("local", "keyword"), ("f", "function"), ("-- c", "comment")]);
        assert_lexed(
            "ruby",
            "def a(b) @c = :d; \"#{e}\" end",
            &[("def", "keyword"), ("a", "function"), ("c", "variable.special"), ("d", "constant"), ("end", "keyword")],
        );
        assert_lexed(
            "sql",
            "SELECT a FROM b WHERE c = 'd' -- e",
            &[("SELECT", "keyword"), ("'", "string"), ("-- e", "comment")],
        );
    }

    #[test]
    fn bundled_grammars_load() {
        assert!(!grammars().is_empty());
        assert!(grammars().is_sorted_by_key(Grammar::name));
        assert_eq!(grammar("Rust").unwrap().name(), "rust");
        assert_eq!(grammar("rs").unwrap().name(), "rust");
        assert!(grammar("nope").is_none());
    }

    fn rust(source: &str) -> Vec<(&str, &str)> {
        lexed(grammar("rust").unwrap(), source)
    }

    #[test]
    fn definitions_are_marked() {
        let definitions = |name: &str, source: &str| {
            let mut names = Vec::new();
            grammar(name).unwrap().lex(source, |token| {
                if token.definition {
                    names.push(source[token.start..token.end].to_owned());
                }
            });
            names
        };
        assert_eq!(
            definitions(
                "rust",
                "pub fn area(side: u8) { let mut total = side; static mut MAX: u8 = total; } struct Shape;"
            ),
            ["area", "total", "MAX", "Shape"]
        );
        assert_eq!(
            definitions("go", "func area() { var total int; total = 1 }\ntype Shape struct{}"),
            ["area", "total", "Shape"]
        );
        assert_eq!(definitions("python", "class Shape:\n    def area(self): return side"), ["Shape", "area"]);
        assert_eq!(definitions("ts", "function area() { const total = 1; return total }"), ["area", "total"]);
    }

    #[test]
    fn rust_comments_and_strings() {
        assert_eq!(
            rust("// a\n/// b\n//! c\n//// d"),
            [("// a", "comment"), ("/// b", "comment.doc"), ("//! c", "comment.doc"), ("//// d", "comment")]
        );
        assert_eq!(
            rust("/* a /* b */ c */ x"),
            [
                ("/*", "comment"),
                (" a ", "comment"),
                ("/*", "comment"),
                (" b ", "comment"),
                ("*/", "comment"),
                (" c ", "comment"),
                ("*/", "comment"),
                ("x", "variable")
            ]
        );
        assert_eq!(
            rust("/** d */ /**/"),
            [("/**", "comment.doc"), (" d ", "comment.doc"), ("*/", "comment.doc"), ("/**/", "comment")]
        );
        assert_eq!(
            rust(r#""a\n{" b"x" r"\" 'c' '\''"#),
            [
                ("\"", "string"),
                ("a", "string"),
                ("\\n", "string.escape"),
                ("{", "string"),
                ("\"", "string"),
                ("b\"", "string"),
                ("x", "string"),
                ("\"", "string"),
                ("r\"\\\"", "string"),
                ("'c'", "string"),
                ("'\\''", "string"),
            ]
        );
    }

    #[test]
    fn rust_words() {
        assert_eq!(
            rust("pub fn area<'a>(&self, x: u8) -> Vec<T> { self.len(); LIMIT }"),
            [
                ("pub", "keyword"),
                ("fn", "keyword"),
                ("area", "function.definition"),
                ("<", "operator"),
                ("'a", "lifetime"),
                (">", "operator"),
                ("(", "punctuation.bracket"),
                ("&", "operator"),
                ("self", "variable.special"),
                (",", "punctuation.delimiter"),
                ("x", "variable"),
                (":", "operator"),
                ("u8", "type.builtin"),
                (")", "punctuation.bracket"),
                ("->", "operator"),
                ("Vec", "type"),
                ("<", "operator"),
                ("T", "type"),
                (">", "operator"),
                ("{", "punctuation.bracket"),
                ("self", "variable.special"),
                (".", "punctuation.delimiter"),
                ("len", "function.method"),
                ("(", "punctuation.bracket"),
                (")", "punctuation.bracket"),
                (";", "punctuation.delimiter"),
                ("LIMIT", "constant"),
                ("}", "punctuation.bracket"),
            ]
        );
        assert_eq!(
            rust("if a.b { run(1..n) } else { vec![true] }"),
            [
                ("if", "keyword.control"),
                ("a", "variable"),
                (".", "punctuation.delimiter"),
                ("b", "property"),
                ("{", "punctuation.bracket"),
                ("run", "function"),
                ("(", "punctuation.bracket"),
                ("1", "number"),
                ("..", "operator"),
                ("n", "variable"),
                (")", "punctuation.bracket"),
                ("}", "punctuation.bracket"),
                ("else", "keyword.control"),
                ("{", "punctuation.bracket"),
                ("vec!", "function.special"),
                ("[", "punctuation.bracket"),
                ("true", "boolean"),
                ("]", "punctuation.bracket"),
                ("}", "punctuation.bracket"),
            ]
        );
        assert_eq!(
            rust("macro_rules! square { } trait Area: dyn Any"),
            [
                ("macro_rules!", "keyword"),
                ("square", "function.special.definition"),
                ("{", "punctuation.bracket"),
                ("}", "punctuation.bracket"),
                ("trait", "keyword"),
                ("Area", "type.interface"),
                (":", "operator"),
                ("dyn", "keyword"),
                ("Any", "type.interface"),
            ]
        );
    }

    #[test]
    fn rust_await_is_a_keyword_after_a_dot() {
        assert_eq!(
            rust("x.await.type"),
            [
                ("x", "variable"),
                (".", "punctuation.delimiter"),
                ("await", "keyword.control"),
                (".", "punctuation.delimiter"),
                ("type", "property"),
            ]
        );
    }

    fn lexed_with<'a>(name: &str, source: &'a str) -> Vec<(&'a str, &'static str)> {
        lexed(grammar(name).unwrap(), source)
    }

    #[test]
    fn go() {
        assert_eq!(
            lexed_with(
                "go",
                "//go:build x\npackage main // c\nfunc (c T) Area(n int) { x := len(s); fmt.Println(c.r, 'a', `r\\n`) }"
            ),
            [
                ("//go:build x", "preproc"),
                ("package", "keyword"),
                ("main", "namespace"),
                ("// c", "comment"),
                ("func", "keyword"),
                ("(", "punctuation.bracket"),
                ("c", "variable"),
                ("T", "variable"),
                (")", "punctuation.bracket"),
                ("Area", "function.call"),
                ("(", "punctuation.bracket"),
                ("n", "variable"),
                ("int", "type.builtin"),
                (")", "punctuation.bracket"),
                ("{", "punctuation.bracket"),
                ("x", "variable"),
                (":=", "operator"),
                ("len", "function.builtin"),
                ("(", "punctuation.bracket"),
                ("s", "variable"),
                (")", "punctuation.bracket"),
                (";", "punctuation.delimiter"),
                ("fmt", "variable"),
                (".", "punctuation.delimiter"),
                ("Println", "function.method.call"),
                ("(", "punctuation.bracket"),
                ("c", "variable"),
                (".", "punctuation.delimiter"),
                ("r", "property"),
                (",", "punctuation.delimiter"),
                ("'", "string"),
                ("a", "string"),
                ("'", "string"),
                (",", "punctuation.delimiter"),
                ("`", "string"),
                ("r\\n", "string"),
                ("`", "string"),
                (")", "punctuation.bracket"),
                ("}", "punctuation.bracket"),
            ]
        );
        // A string ends with its line, and `len` alone is a name.
        assert_eq!(
            lexed_with("go", "a = \"x\\t\nlen = nil"),
            [
                ("a", "variable"),
                ("=", "operator"),
                ("\"", "string"),
                ("x", "string"),
                ("\\t", "string.escape"),
                ("len", "variable"),
                ("=", "operator"),
                ("nil", "constant.builtin"),
            ]
        );
    }

    #[test]
    fn json() {
        assert_eq!(
            lexed_with("jsonc", "{\"a\\\"b\": [-1.5e-3, \"x\\n\", true, null], // c\n}"),
            [
                ("{", "punctuation.bracket"),
                ("\"a\\\"b\"", "property.json_key"),
                (":", "punctuation.delimiter"),
                ("[", "punctuation.bracket"),
                ("-", "number"),
                ("1.5e-3", "number"),
                (",", "punctuation.delimiter"),
                ("\"", "string"),
                ("x", "string"),
                ("\\n", "string.escape"),
                ("\"", "string"),
                (",", "punctuation.delimiter"),
                ("true", "boolean"),
                (",", "punctuation.delimiter"),
                ("null", "constant.builtin"),
                ("]", "punctuation.bracket"),
                (",", "punctuation.delimiter"),
                ("// c", "comment"),
                ("}", "punctuation.bracket"),
            ]
        );
    }

    #[test]
    fn toml() {
        assert_eq!(
            lexed_with("toml", "# c\n[a.b-c]\nx-y = { k = 'v', n = -1 }\n[[bin]]\nd = 07:32\ns = \"\"\"a\n\"\"\""),
            [
                ("# c", "comment"),
                ("[", "punctuation.bracket"),
                ("a", "title"),
                (".", "punctuation.delimiter"),
                ("b-c", "title"),
                ("]", "punctuation.bracket"),
                ("x-y", "property"),
                ("=", "operator"),
                ("{", "punctuation.bracket"),
                ("k", "property"),
                ("=", "operator"),
                ("'", "string"),
                ("v", "string"),
                ("'", "string"),
                (",", "punctuation.delimiter"),
                ("n", "property"),
                ("=", "operator"),
                ("-", "number"),
                ("1", "number"),
                ("}", "punctuation.bracket"),
                ("[[", "punctuation.bracket"),
                ("bin", "title"),
                ("]]", "punctuation.bracket"),
                ("d", "property"),
                ("=", "operator"),
                ("07", "number"),
                (":", "number"),
                ("32", "number"),
                ("s", "property"),
                ("=", "operator"),
                ("\"\"\"", "string"),
                ("a\n", "string"),
                ("\"\"\"", "string"),
            ]
        );
        // An array on its own line is not a table header's bracket pair.
        let mut brackets = Vec::new();
        grammar("toml").unwrap().lex("[a]\nb = [\n1]", |token| brackets.extend(token.bracket));
        assert_eq!(brackets, [Bracket::Open(0), Bracket::Close(0), Bracket::Open(0), Bracket::Close(0)]);
    }

    #[test]
    fn python() {
        let source = "@app.route('/')\nasync def load(self, n: int = 3) -> str:\n    return len(n) @ Shape.x # c";
        assert_eq!(
            lexed_with("py", source),
            [
                ("@", "function.decorator"),
                ("app", "function.decorator"),
                (".", "punctuation.delimiter"),
                ("route", "function.method.call"),
                ("(", "punctuation.bracket"),
                ("'", "string"),
                ("/", "string"),
                ("'", "string"),
                (")", "punctuation.bracket"),
                ("async", "keyword.definition"),
                ("def", "keyword.definition"),
                ("load", "function.definition"),
                ("(", "punctuation.bracket"),
                ("self", "variable.special"),
                (",", "punctuation.delimiter"),
                ("n", "variable"),
                (":", "punctuation.delimiter"),
                ("int", "type.builtin"),
                ("=", "operator"),
                ("3", "number"),
                (")", "punctuation.bracket"),
                ("->", "operator"),
                ("str", "type.builtin"),
                (":", "punctuation.delimiter"),
                ("return", "keyword"),
                ("len", "function.builtin"),
                ("(", "punctuation.bracket"),
                ("n", "variable"),
                (")", "punctuation.bracket"),
                ("@", "operator"),
                ("Shape", "type.class"),
                (".", "punctuation.delimiter"),
                ("x", "property"),
                ("# c", "comment"),
            ]
        );
        let source = "x = Rb'a\\n' + f\"{{{d['k']:>3}}} \\t\"\nmatch = '''a\n'''\nmatch x:\n  case 0: type = str";
        assert_eq!(
            lexed_with("python", source),
            [
                ("x", "variable"),
                ("=", "operator"),
                ("Rb'", "string"),
                ("a", "string"),
                ("\\n", "string.escape"),
                ("'", "string"),
                ("+", "operator"),
                ("f\"", "string"),
                ("{{", "string.escape"),
                ("{", "punctuation.bracket"),
                ("d", "variable"),
                ("[", "punctuation.bracket"),
                ("'", "string"),
                ("k", "string"),
                ("'", "string"),
                ("]", "punctuation.bracket"),
                (":", "punctuation.delimiter"),
                (">", "operator"),
                ("3", "number"),
                ("}", "punctuation.bracket"),
                ("}}", "string.escape"),
                (" ", "string"),
                ("\\t", "string.escape"),
                ("\"", "string"),
                ("match", "variable"),
                ("=", "operator"),
                ("'''", "string"),
                ("a\n", "string"),
                ("'''", "string"),
                ("match", "keyword"),
                ("x", "variable"),
                (":", "punctuation.delimiter"),
                ("case", "keyword"),
                ("0", "number"),
                (":", "punctuation.delimiter"),
                ("type", "variable"),
                ("=", "operator"),
                ("str", "variable"),
            ]
        );
    }

    #[test]
    fn javascript() {
        let source = "#!/bin/node\nconst re = /a\\/[/]/g, x = a / b; // c\nclass A extends B { static #n = 0n }\n`a${ {k: $v}.k }\\n` + obj?.type.of(1)";
        assert_eq!(
            lexed_with("js", source),
            [
                ("#!/bin/node", "comment"),
                ("const", "keyword.declaration"),
                ("re", "variable"),
                ("=", "operator"),
                ("/a\\/[/]/g", "string.regex"),
                (",", "punctuation.delimiter"),
                ("x", "variable"),
                ("=", "operator"),
                ("a", "variable"),
                ("/", "operator"),
                ("b", "variable"),
                (";", "punctuation.delimiter"),
                ("// c", "comment"),
                ("class", "keyword.declaration"),
                ("A", "type.class"),
                ("extends", "keyword"),
                ("B", "type.class"),
                ("{", "punctuation.bracket"),
                ("static", "keyword"),
                ("#n", "variable"),
                ("=", "operator"),
                ("0n", "number"),
                ("}", "punctuation.bracket"),
                ("`", "string"),
                ("a", "string"),
                ("$", "punctuation.special"),
                ("{", "punctuation.bracket"),
                ("{", "punctuation.bracket"),
                ("k", "variable"),
                (":", "punctuation.delimiter"),
                ("$v", "variable"),
                ("}", "punctuation.bracket"),
                (".", "punctuation.delimiter"),
                ("k", "property"),
                ("}", "punctuation.bracket"),
                ("\\n", "string.escape"),
                ("`", "string"),
                ("+", "operator"),
                ("obj", "variable"),
                ("?.", "punctuation.delimiter"),
                ("type", "property"),
                (".", "punctuation.delimiter"),
                ("of", "function.method"),
                ("(", "punctuation.bracket"),
                ("1", "number"),
                (")", "punctuation.bracket"),
            ]
        );
        let source = "type A = { readonly a: string | Kind }; const type = string; x as unknown";
        assert_eq!(
            lexed_with("ts", source),
            [
                ("type", "keyword.declaration"),
                ("A", "type"),
                ("=", "operator"),
                ("{", "punctuation.bracket"),
                ("readonly", "keyword"),
                ("a", "variable"),
                (":", "punctuation.delimiter"),
                ("string", "type.builtin"),
                ("|", "operator"),
                ("Kind", "type"),
                ("}", "punctuation.bracket"),
                (";", "punctuation.delimiter"),
                ("const", "keyword.declaration"),
                ("type", "variable"),
                ("=", "operator"),
                ("string", "variable"),
                (";", "punctuation.delimiter"),
                ("x", "variable"),
                ("as", "keyword"),
                ("unknown", "type.builtin"),
            ]
        );
    }

    #[test]
    fn rust_attributes() {
        assert_eq!(
            rust("#[derive(Debug, PartialEq)]\n#![cfg(feature = \"a\")]\nfn f() {}"),
            [
                ("#", "punctuation.special"),
                ("[", "punctuation.bracket"),
                ("derive", "attribute"),
                ("(", "punctuation.bracket"),
                ("Debug", "type"),
                (",", "punctuation.delimiter"),
                ("PartialEq", "type"),
                (")", "punctuation.bracket"),
                ("]", "punctuation.bracket"),
                ("#!", "punctuation.special"),
                ("[", "punctuation.bracket"),
                ("cfg", "attribute"),
                ("(", "punctuation.bracket"),
                ("feature", "attribute"),
                ("=", "operator"),
                ("\"", "string"),
                ("a", "string"),
                ("\"", "string"),
                (")", "punctuation.bracket"),
                ("]", "punctuation.bracket"),
                ("fn", "keyword"),
                ("f", "function.definition"),
                ("(", "punctuation.bracket"),
                (")", "punctuation.bracket"),
                ("{", "punctuation.bracket"),
                ("}", "punctuation.bracket"),
            ]
        );
    }
}
