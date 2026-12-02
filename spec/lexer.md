# Lexer

`crates/lexer` is the in-tree syntax lexer, the editor's only source of
syntax (it replaced tree-sitter and the `limn` highlighter). It has no editor dependencies: it takes a `&str` and
calls back with tokens.

## Status

- Bundled grammars (`crates/lexer/src/grammars/<name>.toml`): Bash (also
  `.env`), C, C++, CSS, CSV, Diff, Dockerfile, Fish, Go, HCL (Terraform), HTML, INI,
  Java, JavaScript (also JSX and TSX), JSON (also JSONC), Kotlin, Log, Lua,
  Makefile, Markdown, Python, Regex, Ruby, Rust, SQL, Swift, TOML, TypeScript,
  XML, YAML, Zig. Adding a language is adding a file there and to `SOURCES`,
  and a case to `test/lexer_test` (`test.md`).
- Every highlighted buffer is highlighted by one of them (`languages.md`);
  there is no other highlighter. Languages not in the list (C#, PHP, Perl,
  Haskell, Scala, Dart, Elixir, ...) are not highlighted, nor are Go Mod, Go
  Work and Git Commit buffers.
- What the editor builds on the tokens (scopes, brackets, auto-indent,
  selection, embedded languages) is in `languages.md`.

## Decisions

- A grammar is a TOML file, read on first use; a bundled grammar that fails to
  compile panics, which the crate's tests catch. There is no regex engine and
  no code generation.
- A token carries a capture (a theme capture name taken straight from the
  grammar, so a grammar can use any name the theme styles), a class (code,
  string, comment, or text for a markup language's prose) and, for brackets,
  the pair and side. Capture names are one table shared by all grammars, so a
  token of an embedded grammar needs no translation (at most 256 names). Code without a
  capture is not reported: a gap between tokens is plain code.
- A grammar is a stack of modes, starting in `main`. A mode is an ordered list
  of rules; the first rule that matches at an offset wins, and bytes no rule
  matches are skipped. Each mode has a 256-entry table from a token's first
  byte to the rules that can start with it.
- A rule matches literals (`lit`, longest first within one rule), a word
  (`word`, an identifier classified by a `[words.<name>]` table) or a named
  scanner (`scan`). It can require what follows without consuming it (`peek`),
  match only at the start of a line (`line_start`), run to the end of the
  line (`line`), and `push` a mode, `set` it (replace the current one: a
  tag's `>` turns the tag into its children) or `pop`. With `keep` a rule
  that pops or sets leaves its text to the next mode (a `}` ends a CSS value
  and still closes the block). `prefix` lists letters, in any
  case, one of which precedes the literal (`f"`, `Rb'`).
- A mode can give the text between its rule matches a capture (a string's
  body), end with its line (`line`, a single-line string), append another
  mode's own rules to its own (`include`), and be `balanced`: it counts
  brackets and pops when the bracket that opened it closes (an attribute, an
  interpolation). That bracket is the pushing token if it is one, or else the
  first bracket after it.
- A grammar with `base = "<name>"` is that grammar with its own keys on top,
  and its own modes and word tables replacing the base's of the same name
  (TypeScript is JavaScript with a `main` mode that has no JSX rule).
- Embedding: a rule with `embed = "<grammar>"` and `until = "<text>"` hands
  what follows its token to that grammar, up to the first `until` in any
  ASCII case (found before the embedded text is lexed, as HTML ends a script),
  which the embedding grammar lexes. `embed = "@fence"` is a Markdown code
  fence: the rule's token is the opening line, its first word names the
  grammar, and the closing line gets the rule's capture. An unknown name
  leaves the content plain. The embedded grammar lexes its part on its own,
  from its `main` mode; `Grammar::lex_regions` reports each part.
- `brackets` are tokens in every code mode, after the mode's own rules. A
  rule whose only literal is one bracket character is that bracket too.
- A word is letters, digits, `_` and non-ASCII, plus the table's `chars`
  (TOML's `-`) and `start_chars` (JavaScript's `$`, `#`). Its capture is the
  first that applies:
  - `context`: a table for words after one of some tokens, spaces allowed
    between (a type name after `:`, Rust's `.await`);
  - `after`: the token right before it (`.field`), or `method` if `before`
    applies too (`.method(`). This is above the word table, so a keyword
    after a dot is a property;
  - `table`; `soft_table` for words that are keywords only before a word, a
    string or an opening bracket on the same line (`type Name`, not
    `type = 1`); `before_table` for words that count only where `before`
    applies (`len(`);
  - `after_word`: the word before it (`fn name`);
  - its shape (`UPPER`, `Capitalized`);
  - `suffix`, text that joins the token (`name!`); `before`, the text after
    it and any spaces (`name(`, `key =`); the default.
- A word right after one of the table's `defines` words (`fn`, `let`), and
  not itself a table word (`let mut`), is flagged as a definition whatever
  its capture; spell check reads the flag. Names defined without a keyword
  (parameters, fields, Go's `:=`, method receivers) are not flagged.
- What rules cannot describe is a scanner written in Rust (`scan.rs`) and
  named from the grammar: `number`, `escape`, `double_quoted` (a whole string,
  for a JSON key before `:`), `js_regex` (a regex unless the `/` follows a
  value), `jsx_start` (the `<` of a JSX tag: before a name or `>`, not after
  a value, and not `<T,>` or `<T extends`), `rust_raw_string`, `rust_char`, `rust_lifetime`, `md_strong` / `md_emphasis` /
  `md_strike` / `md_code` (Markdown spans, closed on their line or paragraph),
  `log_timestamp` (a date, a time or both, with fraction and zone),
  `yaml_block_scalar` (the lines indented under `|` or `>`), `sh_comment` (a
  `#` that starts a word), `sh_heredoc` and `rb_heredoc` (to the line that is
  the remembered delimiter). Adding one is the
  way to extend the engine.
- The whole source is lexed in one pass with no saved state (4 to 7 ms per
  MiB in a release build, depending on the grammar).

## Known limits (against a real parser)

CSV:

- Columns are coloured in a cycle of seven (plain, then the `keyword`,
  `string`, `number`, `constructor`, `type` and `attribute` colours), so the
  eighth column looks like the first. The colours mean nothing else: a number
  is not coloured as a number. This is all grammar (a mode per column), no
  engine support.
- Only `,` separates; `.tsv` and `;`-separated files are not highlighted.
- A quoted field may span lines; an unclosed quote colours the rest of the file.

Log (`.log`, `syslog`):

- One grammar for any application or system log, with no notion of a format:
  it colours tokens wherever they are on the line. Level words (`ERROR`,
  `warn`, `Info`, `DEBUG`, ...; upper, lower and capitalized) use the theme's
  `log.error` / `log.warn` / `log.info` / `log.debug` colours; numeric
  timestamps and brackets are dimmed; double-quoted strings, numbers,
  `key=` names, `true`/`false`/`null` and `http(s)` URLs are coloured.
- A level word is coloured in message text too ("an error occurred"), and
  only the word, not its line.
- Not recognised: month-name dates (`Dec  2`, `02/Dec/2026`; their time is),
  single-letter levels, single-quoted strings (apostrophes), paths, and
  fields known only by position (nginx's status code is a plain number).

Fish:

- `set` and `for` name a variable only when the name comes right after
  (`set name`, not `set -l name`).
- The `)` of `$(…)` in a string has no opening bracket token.
- Options (`-l`, `--argument`) and command names have no capture.

Rust:

- `<` `>` are always operators, never brackets.
- Enum variants, parameters, macro fragment specifiers and traits after
  `impl` have no capture of their own; only `trait X` and `dyn X` are traits.
- A primitive type name is `type.builtin` anywhere, including in a path.
- An unclosed `#[` keeps the attribute mode until brackets balance again.
- `r#ident` is not read as one identifier.

Go:

- A type is known only by `type Name` and the built-in names, so receiver,
  parameter, generic and qualified types (`context.Context`) are plain names
  or properties.
- A method name in its declaration is `function.call`; struct fields, keyed
  literal fields and labels have no capture.

JSON: a key is a string directly followed by `:` (`"a" :` is a string).

TOML:

- A `[` that starts a line opens a table header, also inside a multi-line
  array of arrays. `[[`/`]]` are not bracket pairs.
- Quoted keys are strings, and a date and time is coloured as a number.

Python:

- Docstrings are plain strings, and escapes are coloured in raw strings too.
- An f-string's `!r` and format spec are lexed as code.
- Parameters, keyword arguments and `@property`-style built-in decorators
  have no capture of their own; a called decorator is `function.method.call`.
- A built-in type name is a type after `:`, `->`, `|`, `[`, `,` or when called.

JavaScript and TypeScript:

- JSX is lexed in JavaScript and TSX files only. A tag opens where an
  expression can start, so one right after `)`, `]` or `}` is missed, and a
  JSX comment in a tag's attributes is not a comment.
- The `element` scope (JSX comments for toggle comment) is the text between
  tags, ends included, not the whole element: a tag line directly under
  `return (` is commented with `//`.
- TypeScript's `function_name_before_type_arguments` scope is gone: completing
  a function name that already has type arguments does not prefer the label.
- Every capitalized name is a type, including enum members.
- Object keys, parameters, and functions assigned to a name have no capture.
- A primitive type name is a type only after `:`, `|`, `&`, `<`, `=>`, `as`,
  `is`, `keyof`, `extends`, `satisfies`.
- `?` and `:` are always delimiters, `|` and `&` always operators, and the
  braces of `${}` are plain brackets. Regex flags are part of the regex.
- A regex after `)`, `]` or `}` is read as a division.

Auto-indent (all lexer languages): only brackets and the language's
`increase_indent_pattern` / decrease patterns indent. A continued expression
(`let x =`, a `.method()` chain, a `where` clause) is no longer indented,
`<`/`>` do not indent, and a decrease pattern outdents one level from the
line before, whatever block it follows (`valid_after` is not consulted).

Markdown:

- Emphasis, strong, strike and code spans are single tokens: nothing nests
  inside them, emphasis does not cross a line, and inline HTML tags are plain
  text. A `*`/`_` run opens only before a non-space.
- A heading is `#` to the end of its line; setext headings (`===` underlines),
  indented code blocks and reference definitions are not marked.
- A code fence embeds the grammar its first word names; front matter is not YAML.

HTML: `<script>` is always JavaScript and `<style>` CSS, whatever `type` says;
tag names are matched in lower case; `style=""`/`on*=""` attributes are strings.

CSS: a block after an at-rule other than `@font-face`, `@page`, `@property`,
`@counter-style`, `@position-try` holds rules; in a block, a word before `:`
is a property, so a nested selector like `a:hover {` starts as one.

YAML: a key is a word directly before `: ` (keys with spaces are strings);
a plain scalar is a string word by word; a `#` starts a comment only at the
start of a word.

Bash: the rest of the line a here-document starts on belongs to it, and its
body is one string (no `$var` inside). A here-document delimiter starts with
a letter.

The other grammars (C family, Lua, Ruby, SQL, ...) are word tables over a
shared C-like skeleton: keywords, built-in types, strings, comments, numbers
and called names.
