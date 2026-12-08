//! Builds a [`Grammar`] from its TOML source.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::PoisonError;

use exception::Exception;
use exception::exception;
use serde::Deserialize;

use crate::Action;
use crate::Bracket;
use crate::Candidate;
use crate::Class;
use crate::Embed;
use crate::Grammar;
use crate::Matcher;
use crate::Mode;
use crate::NO_CANDIDATES;
use crate::Rule;
use crate::scan::is_ident_start;
use crate::scan::scanner;
use crate::words::Context;
use crate::words::Table;
use crate::words::Words;
use crate::words::ident_bytes;

const START_MODE: &str = "main";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GrammarDef {
    name: String,
    /// The grammar this one is a copy of, but for the keys, modes and word tables it defines itself.
    #[serde(default, rename = "base")]
    _base: Option<String>,
    #[serde(default)]
    aliases: Vec<String>,
    /// Pairs such as `"()"`, tokens in every code mode.
    #[serde(default)]
    brackets: Vec<String>,
    bracket_capture: Option<String>,
    #[serde(default)]
    words: BTreeMap<String, WordsDef>,
    mode: BTreeMap<String, ModeDef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModeDef {
    #[serde(default)]
    class: Class,
    capture: Option<String>,
    #[serde(default)]
    balanced: bool,
    /// The mode ends with its line.
    #[serde(default)]
    line: bool,
    /// A mode whose own rules follow this mode's.
    include: Option<String>,
    rules: Vec<RuleDef>,
}

/// One of `lit`, `word` (a `[words.<name>]` table) or `scan` says what the rule matches.
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleDef {
    lit: Option<Literals>,
    /// Letters, in any case, one of which comes before the literal: `f"`.
    prefix: Option<Literals>,
    word: Option<String>,
    scan: Option<String>,
    peek: Option<Literals>,
    capture: Option<String>,
    /// Defaults to the pushed mode's class, or else the rule's mode's.
    class: Option<Class>,
    #[serde(default)]
    line_start: bool,
    #[serde(default)]
    line: bool,
    push: Option<String>,
    /// The mode that replaces the current one.
    set: Option<String>,
    /// The rule only pops or sets: the text it matches is left for the next mode.
    #[serde(default)]
    keep: bool,
    #[serde(default)]
    pop: bool,
    /// The grammar that lexes what follows the token, up to `until`; or
    /// `@fence` for a Markdown code fence.
    embed: Option<String>,
    until: Option<String>,
}

#[derive(Clone, Deserialize)]
#[serde(untagged)]
enum Literals {
    One(String),
    Many(Vec<String>),
}

/// Each table is from a capture to space-separated words; the other maps are from a literal to its
/// capture.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WordsDef {
    /// Characters a word can contain besides letters, digits and `_`.
    #[serde(default)]
    chars: String,
    /// Characters a word can also start with.
    #[serde(default)]
    start_chars: String,
    #[serde(default)]
    context: Vec<ContextDef>,
    #[serde(default)]
    table: BTreeMap<String, String>,
    #[serde(default)]
    soft_table: BTreeMap<String, String>,
    #[serde(default)]
    before_table: BTreeMap<String, String>,
    #[serde(default)]
    after_word: BTreeMap<String, String>,
    #[serde(default)]
    after: BTreeMap<String, String>,
    method: Option<String>,
    upper: Option<String>,
    capitalized: Option<String>,
    #[serde(default)]
    suffix: BTreeMap<String, String>,
    #[serde(default)]
    before: BTreeMap<String, String>,
    default: Option<String>,
    /// Space-separated words that the name being defined follows.
    #[serde(default)]
    defines: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ContextDef {
    after: Literals,
    capture: String,
    words: String,
}

/// Capture names are leaked: there are a few dozen, shared by every grammar.
#[derive(Default)]
struct Captures(Vec<&'static str>);

/// The captures of every grammar, so that a token of an embedded grammar
/// means the same to the embedding one.
static CAPTURES: Mutex<Captures> = Mutex::new(Captures(Vec::new()));

pub(crate) fn captures() -> Vec<&'static str> {
    CAPTURES.lock().unwrap_or_else(PoisonError::into_inner).0.clone()
}

impl Captures {
    fn intern(&mut self, name: &str) -> Result<u8, Exception> {
        let ix = self.0.iter().position(|capture| *capture == name).unwrap_or_else(|| {
            self.0.push(Box::leak(Box::from(name)));
            self.0.len() - 1
        });
        u8::try_from(ix).map_err(|error| exception!("too many captures", source = error))
    }

    fn intern_optional(&mut self, name: Option<&String>) -> Result<Option<u8>, Exception> {
        name.map(|name| self.intern(name)).transpose()
    }
}

/// The literals as bytes, longest first so that `==` is tried before `=`.
fn literals(literals: Option<Literals>) -> Result<Vec<Box<[u8]>>, Exception> {
    let mut literals = match literals {
        None => Vec::new(),
        Some(Literals::One(literal)) => vec![literal],
        Some(Literals::Many(literals)) => literals,
    };
    if literals.iter().any(String::is_empty) {
        return Err(exception!("empty literal"));
    }
    literals.sort_by_key(|literal| usize::MAX - literal.len());
    Ok(literals.into_iter().map(|literal| literal.into_bytes().into()).collect())
}

/// Every way to write `text` in upper and lower case ASCII.
fn case_variants(text: &str) -> Vec<String> {
    let mut variants = vec![String::new()];
    for char in text.chars() {
        let (lower, upper) = (char.to_ascii_lowercase(), char.to_ascii_uppercase());
        let mut extended = Vec::new();
        for variant in variants {
            extended.push(format!("{variant}{lower}"));
            if upper != lower {
                extended.push(format!("{variant}{upper}"));
            }
        }
        variants = extended;
    }
    variants
}

/// The rule's literals, each after every case of every prefix if there are prefixes.
fn prefixed(prefix: Option<&Literals>, literal: Option<Literals>) -> Option<Literals> {
    let (Some(prefix), Some(literal)) = (prefix, &literal) else {
        return literal;
    };
    let list = |literals: &Literals| match literals {
        Literals::One(literal) => vec![literal.clone()],
        Literals::Many(literals) => literals.clone(),
    };
    let prefixes = list(prefix).iter().flat_map(|prefix| case_variants(prefix)).collect::<Vec<_>>();
    let literals = list(literal);
    Some(Literals::Many(
        prefixes.iter().flat_map(|prefix| literals.iter().map(move |literal| format!("{prefix}{literal}"))).collect(),
    ))
}

fn compile_table(def: &BTreeMap<String, String>, captures: &mut Captures) -> Result<Table, Exception> {
    let mut table = Table::default();
    for (capture, list) in def {
        let capture = captures.intern(capture)?;
        for word in list.split_ascii_whitespace() {
            if table.insert(word.as_bytes().into(), capture).is_some() {
                return Err(exception!(format!("word `{word}` is listed twice")));
            }
        }
    }
    Ok(table)
}

fn compile_words(def: &WordsDef, captures: &mut Captures) -> Result<Words, Exception> {
    let mut by_literal = |map: &BTreeMap<String, String>| {
        map.iter()
            .map(|(literal, capture)| {
                if literal.is_empty() {
                    return Err(exception!("empty literal"));
                }
                Ok((literal.as_bytes().into(), captures.intern(capture)?))
            })
            .collect::<Result<Vec<_>, Exception>>()
    };
    let (after_word, after) = (by_literal(&def.after_word)?, by_literal(&def.after)?);
    // Longest first, so that `:=` is tried before `:`.
    let (mut suffix, mut before) = (by_literal(&def.suffix)?, by_literal(&def.before)?);
    suffix.sort_by_key(|(literal, _): &(Box<[u8]>, u8)| usize::MAX - literal.len());
    before.sort_by_key(|(literal, _): &(Box<[u8]>, u8)| usize::MAX - literal.len());
    let mut contexts = Vec::new();
    for context in &def.context {
        let table = BTreeMap::from([(context.capture.clone(), context.words.clone())]);
        contexts
            .push(Context { after: literals(Some(context.after.clone()))?, table: compile_table(&table, captures)? });
    }
    Ok(Words {
        continues: ident_bytes(format!("{}{}", def.chars, def.start_chars).as_bytes()),
        contexts,
        table: compile_table(&def.table, captures)?,
        soft_table: compile_table(&def.soft_table, captures)?,
        defines: def.defines.split_ascii_whitespace().map(|word| word.as_bytes().into()).collect(),
        before_table: compile_table(&def.before_table, captures)?,
        after_word,
        after,
        suffix,
        before,
        method: captures.intern_optional(def.method.as_ref())?,
        upper: captures.intern_optional(def.upper.as_ref())?,
        capitalized: captures.intern_optional(def.capitalized.as_ref())?,
        default: captures.intern_optional(def.default.as_ref())?,
    })
}

/// A rule and what decides the bytes it can start with.
struct Built {
    rule: Rule,
    literals: Vec<Box<[u8]>>,
    starts: Box<dyn Fn(u8) -> bool>,
}

const fn never(_: u8) -> bool {
    false
}

struct Names<'a> {
    modes: Vec<&'a str>,
    words: Vec<&'a str>,
}

impl Names<'_> {
    fn mode(&self, name: &str) -> Result<usize, Exception> {
        self.modes.iter().position(|mode| *mode == name).ok_or_else(|| exception!(format!("unknown mode `{name}`")))
    }
}

fn compile_rule(
    def: RuleDef,
    mode: &ModeDef,
    grammar: &GrammarDef,
    names: &Names,
    captures: &mut Captures,
) -> Result<Built, Exception> {
    if def.prefix.is_some() && def.lit.is_none() {
        return Err(exception!("`prefix` needs `lit`"));
    }
    let literals = literals(prefixed(def.prefix.as_ref(), def.lit))?;
    let (matcher, starts): (_, Box<dyn Fn(u8) -> bool>) = match (literals.is_empty(), &def.word, &def.scan) {
        (false, None, None) => (Matcher::Literal, Box::new(never)),
        (true, Some(word), None) => {
            let words = names.words.iter().position(|name| name == word);
            let words = words.ok_or_else(|| exception!(format!("unknown words `{word}`")))?;
            let start_chars = grammar.words[word].start_chars.clone().into_bytes();
            (Matcher::Word(words), Box::new(move |byte| is_ident_start(byte) || start_chars.contains(&byte)))
        }
        (true, None, Some(scan)) => {
            let scanner = scanner(scan).ok_or_else(|| exception!(format!("unknown scan `{scan}`")))?;
            (Matcher::Scan(scanner.scan), Box::new(scanner.starts))
        }
        _ => return Err(exception!("a rule needs exactly one of `lit`, `word` and `scan`")),
    };
    let action = match (&def.push, &def.set, def.pop) {
        (None, None, false) => Action::Stay,
        (Some(push), None, false) => Action::Push(names.mode(push)?),
        (None, Some(set), false) => Action::Set(names.mode(set)?),
        (None, None, true) => Action::Pop,
        _ => return Err(exception!("a rule cannot both push and pop, or set")),
    };
    if def.keep && !matches!(action, Action::Pop | Action::Set(_)) {
        return Err(exception!("`keep` needs `pop` or `set`"));
    }
    let embed = match (def.embed.as_deref(), &def.until) {
        (None, None) => None,
        (Some("@fence"), None) => Some(Embed::Fence),
        (Some(name), Some(until)) if !until.is_empty() => {
            Some(Embed::Grammar { name: name.into(), until: until.to_ascii_lowercase().into_bytes().into() })
        }
        _ => return Err(exception!("`embed` names a grammar and needs `until`")),
    };
    let pushed = def.push.as_ref().or(def.set.as_ref());
    let pushed_class = pushed.and_then(|push| Some(grammar.mode.get(push)?.class));
    // A rule for one bracket character is that bracket.
    let bracket = match &*literals {
        [literal] => grammar.brackets.iter().enumerate().find_map(|(pair, text)| {
            let pair = u8::try_from(pair).ok()?;
            let &[open, close] = text.as_bytes() else {
                return None;
            };
            if **literal == [open] {
                Some(Bracket::Open(pair))
            } else {
                (**literal == [close]).then_some(Bracket::Close(pair))
            }
        }),
        _ => None,
    };
    let rule = Rule {
        matcher,
        peek: self::literals(def.peek)?,
        capture: captures.intern_optional(def.capture.as_ref())?,
        class: def.class.or(pushed_class).unwrap_or(mode.class),
        line_start: def.line_start,
        line: def.line,
        keep: def.keep,
        bracket,
        action,
        embed,
    };
    Ok(Built { rule, literals, starts })
}

/// Pops a mode before the end of its line.
fn line_end_rule(mode: &ModeDef) -> Built {
    let rule = Rule {
        matcher: Matcher::Literal,
        peek: Vec::new(),
        capture: None,
        class: mode.class,
        line_start: false,
        line: false,
        keep: true,
        bracket: None,
        action: Action::Pop,
        embed: None,
    };
    Built { rule, literals: vec![Box::from(*b"\n")], starts: Box::new(never) }
}

fn bracket_rules(grammar: &GrammarDef, captures: &mut Captures) -> Result<Vec<Built>, Exception> {
    let capture = captures.intern_optional(grammar.bracket_capture.as_ref())?;
    let mut rules = Vec::new();
    for (pair, text) in grammar.brackets.iter().enumerate() {
        let pair = u8::try_from(pair).map_err(|error| exception!("too many brackets", source = error))?;
        let &[open, close] = text.as_bytes() else {
            return Err(exception!(format!("bracket pair `{text}` is not two ASCII characters")));
        };
        for (literal, bracket) in [(open, Bracket::Open(pair)), (close, Bracket::Close(pair))] {
            let rule = Rule {
                matcher: Matcher::Literal,
                peek: Vec::new(),
                capture,
                class: Class::Code,
                line_start: false,
                line: false,
                keep: false,
                bracket: Some(bracket),
                action: Action::Stay,
                embed: None,
            };
            rules.push(Built { rule, literals: vec![[literal].into()], starts: Box::new(never) });
        }
    }
    Ok(rules)
}

fn compile_mode(def: &ModeDef, built: Vec<Built>, captures: &mut Captures) -> Result<Mode, Exception> {
    let mut dispatch = [NO_CANDIDATES; 256];
    let mut candidates = Vec::<Box<[Candidate]>>::new();
    for byte in 0..=u8::MAX {
        let mut list = Vec::new();
        for (rule, built) in built.iter().enumerate() {
            let literals = built.literals.iter().filter(|literal| literal[0] == byte);
            list.extend(literals.map(|literal| Candidate { rule, literal: literal.clone() }));
            if (built.starts)(byte) {
                list.push(Candidate { rule, literal: Box::default() });
            }
        }
        if list.is_empty() {
            continue;
        }
        let ix = candidates.iter().position(|candidates| **candidates == *list).unwrap_or_else(|| {
            candidates.push(list.into());
            candidates.len() - 1
        });
        dispatch[usize::from(byte)] =
            u8::try_from(ix).ok().filter(|ix| *ix != NO_CANDIDATES).ok_or_else(|| exception!("too many rules"))?;
    }
    Ok(Mode {
        class: def.class,
        capture: captures.intern_optional(def.capture.as_ref())?,
        balanced: def.balanced,
        rules: built.into_iter().map(|built| built.rule).collect(),
        dispatch,
        candidates,
    })
}

/// Compiles the grammars, each on top of its `base` if it names one among them.
pub(crate) fn compile_all(sources: &[&str]) -> Result<Vec<Grammar>, Exception> {
    let tables = sources
        .iter()
        .map(|source| Ok(toml::from_str::<toml::Table>(source)?))
        .collect::<Result<Vec<_>, Exception>>()?;
    let name = |table: &toml::Table| table.get("name").and_then(toml::Value::as_str).map(str::to_owned);
    let mut grammars = Vec::new();
    for table in &tables {
        let merged = match table.get("base").and_then(toml::Value::as_str) {
            None => table.clone(),
            Some(base) => {
                let base_table = tables.iter().find(|table| name(table).as_deref() == Some(base));
                merge(base_table.ok_or_else(|| exception!(format!("unknown base `{base}`")))?, table)
            }
        };
        let grammar = compile_def(toml::Value::Table(merged).try_into()?);
        grammars.push(
            grammar.map_err(|error| {
                exception!(format!("grammar `{}`", name(table).unwrap_or_default()), source = error)
            })?,
        );
    }
    grammars.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(grammars)
}

/// `base` with the keys of `table` on top; for `mode` and `words`, with its modes and word tables on top.
fn merge(base: &toml::Table, table: &toml::Table) -> toml::Table {
    let mut merged = base.clone();
    for (key, value) in table {
        match (merged.get_mut(key), value) {
            (Some(toml::Value::Table(merged)), toml::Value::Table(table)) if key == "mode" || key == "words" => {
                merged.extend(table.clone());
            }
            _ => {
                merged.insert(key.clone(), value.clone());
            }
        }
    }
    merged
}

fn compile_def(grammar: GrammarDef) -> Result<Grammar, Exception> {
    let mut captures = CAPTURES.lock().unwrap_or_else(PoisonError::into_inner);
    let captures = &mut *captures;
    if !grammar.mode.contains_key(START_MODE) {
        return Err(exception!(format!("no `{START_MODE}` mode")));
    }
    let mode_names = grammar.mode.keys().filter(|name| *name != START_MODE).cloned();
    let mode_names = std::iter::once(START_MODE.to_owned()).chain(mode_names).collect::<Vec<_>>();
    let word_names = grammar.words.keys().cloned().collect::<Vec<_>>();
    let names = Names {
        modes: mode_names.iter().map(String::as_str).collect(),
        words: word_names.iter().map(String::as_str).collect(),
    };

    let words = grammar.words.values().map(|words| compile_words(words, captures)).collect::<Result<_, Exception>>()?;
    let mut modes = Vec::new();
    for (ix, name) in mode_names.iter().enumerate() {
        let mode = &grammar.mode[name];
        let mut rules = mode.rules.clone();
        if let Some(include) = &mode.include {
            let included = grammar.mode.get(include).ok_or_else(|| exception!(format!("unknown mode `{include}`")))?;
            rules.extend(included.rules.iter().cloned());
        }
        let mut built = Vec::new();
        if mode.line {
            if ix == 0 {
                return Err(exception!(format!("the `{START_MODE}` mode cannot end with a line")));
            }
            built.push(line_end_rule(mode));
        }
        for (rule_ix, rule) in rules.into_iter().enumerate() {
            let rule = compile_rule(rule, mode, &grammar, &names, captures);
            built.push(
                rule.map_err(|error| exception!(format!("mode `{name}`, rule {}", rule_ix + 1), source = error))?,
            );
        }
        if mode.class == Class::Code {
            built.extend(bracket_rules(&grammar, captures)?);
        }
        modes.push(compile_mode(mode, built, captures)?);
    }
    Ok(Grammar {
        name: grammar.name.into(),
        aliases: grammar.aliases.into_iter().map(Into::into).collect(),
        modes,
        words,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile(source: &str) -> Result<Grammar, Exception> {
        compile_def(toml::from_str(source)?)
    }

    fn error(source: &str) -> String {
        format!("{:#}", compile(source).err().unwrap())
    }

    fn grammar(rest: &str) -> String {
        format!("name = \"t\"\n{rest}")
    }

    #[test]
    fn captures_are_interned_once() {
        let mut captures = Captures::default();
        assert_eq!(captures.intern("a").unwrap(), 0);
        assert_eq!(captures.intern("b").unwrap(), 1);
        assert_eq!(captures.intern("a").unwrap(), 0);
        assert_eq!(captures.intern_optional(None).unwrap(), None);
        assert_eq!(captures.intern_optional(Some(&"b".to_owned())).unwrap(), Some(1));
        for ix in 2..=255 {
            captures.intern(&ix.to_string()).unwrap();
        }
        captures.intern("one more").err().unwrap();
    }

    #[test]
    fn literals_are_sorted_longest_first() {
        let sorted = literals(Some(Literals::Many(vec!["=".into(), "===".into(), "==".into()]))).unwrap();
        assert_eq!(sorted, [Box::from(*b"==="), Box::from(*b"=="), Box::from(*b"=")]);
        assert_eq!(literals(Some(Literals::One("a".into()))).unwrap(), [Box::from(*b"a")]);
        assert!(literals(None).unwrap().is_empty());
        literals(Some(Literals::One(String::new()))).err().unwrap();
    }

    #[test]
    fn compile_words_fills_the_table() {
        let def: WordsDef = toml::from_str(
            r#"
            default = "variable"
            before = { "(" = "function" }
            table = { keyword = "if else", boolean = "true" }
            "#,
        )
        .unwrap();
        let mut captures = Captures::default();
        let words = compile_words(&def, &mut captures).unwrap();
        assert_eq!(words.table.len(), 3);
        assert_eq!(words.table[&b"if"[..]], words.table[&b"else"[..]]);
        assert_eq!(words.before.len(), 1);
        let def: WordsDef = toml::from_str(r#"before = { ":" = "a", ":=" = "b" }"#).unwrap();
        assert_eq!(&*compile_words(&def, &mut captures).unwrap().before[0].0, b":=");
        assert!(words.default.is_some() && words.upper.is_none());

        let def: WordsDef = toml::from_str(r#"table = { a = "x", b = "x" }"#).unwrap();
        compile_words(&def, &mut captures).err().unwrap();
    }

    #[test]
    fn compile_rejects_bad_grammars() {
        assert!(error(&grammar("[mode.other]\nrules = []")).contains("no `main` mode"));
        assert!(error(&grammar("[mode.main]\nrules = [{ lit = \"a\", push = \"x\" }]")).contains("unknown mode `x`"));
        assert!(error(&grammar("[mode.main]\nrules = [{ word = \"x\" }]")).contains("unknown words `x`"));
        assert!(error(&grammar("[mode.main]\nrules = [{ scan = \"x\" }]")).contains("unknown scan `x`"));
        assert!(error(&grammar("[mode.main]\nrules = [{ capture = \"x\" }]")).contains("exactly one"));
        assert!(error(&grammar("[mode.main]\nrules = [{ lit = \"a\", scan = \"number\" }]")).contains("rule 1"));
        assert!(
            error(&grammar("[mode.main]\nrules = [{ lit = \"a\", push = \"main\", pop = true }]")).contains("both")
        );
        assert!(error(&grammar("brackets = [\"(\"]\n[mode.main]\nrules = []")).contains("bracket pair"));
        assert!(error(&grammar("[mode.main]\nrules = [{ lit = \"a\", colour = \"x\" }]")).contains("colour"));
    }

    #[test]
    fn compile_all_puts_a_grammar_on_its_base() {
        let base = r#"name = "b"
aliases = ["bb"]
[words.w]
[mode.main]
rules = [{ lit = "x" }]
[mode.other]
rules = []"#;
        let derived = "name = \"a\"\naliases = []\nbase = \"b\"\n[mode.main]\nrules = []";
        let grammars = compile_all(&[base, derived]).unwrap();
        // Sorted by name; the derived grammar has its own `main` and the base's other mode.
        assert_eq!(grammars.iter().map(|grammar| &*grammar.name).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(grammars[0].modes.len(), 2);
        assert!(grammars[0].modes[0].rules.is_empty() && grammars[0].aliases.is_empty());
        assert_eq!(grammars[1].modes[0].rules.len(), 1);
        let error = compile_all(&["name = \"a\"\nbase = \"zz\"\n[mode.main]\nrules = []"]).err().unwrap();
        assert!(format!("{error:#}").contains("unknown base `zz`"));
    }

    #[test]
    fn compile_rule_reads_set_and_embed() {
        let rules = |rule: &str| compile(&grammar(&format!("[mode.main]\nrules = [{rule}]")));
        let grammar = rules("{ lit = \"a\", set = \"main\", embed = \"css\", until = \"</S\" }").unwrap();
        let rule = &grammar.modes[0].rules[0];
        assert!(matches!(rule.action, Action::Set(0)));
        assert!(matches!(&rule.embed, Some(Embed::Grammar { name, until }) if &**name == "css" && &**until == b"</s"));
        assert!(matches!(
            rules("{ lit = \"a\", embed = \"@fence\" }").unwrap().modes[0].rules[0].embed,
            Some(Embed::Fence)
        ));
        assert!(format!("{:#}", rules("{ lit = \"a\", embed = \"css\" }").err().unwrap()).contains("needs `until`"));
        assert!(
            format!("{:#}", rules("{ lit = \"a\", set = \"main\", pop = true }").err().unwrap()).contains("or set")
        );
    }

    #[test]
    fn compile_rule_takes_class_from_the_pushed_mode() {
        let grammar = compile(&grammar(
            r#"
            brackets = ["()"]
            [mode.main]
            rules = [{ lit = "'", push = "string" }, { lit = "%", class = "comment" }, { lit = "+" }]
            [mode.string]
            class = "string"
            rules = [{ lit = "'", pop = true }]
            "#,
        ))
        .unwrap();
        let classes = grammar.modes[0].rules.iter().map(|rule| rule.class).collect::<Vec<_>>();
        assert_eq!(classes, [Class::String, Class::Comment, Class::Code, Class::Code, Class::Code]);
        // Brackets are added to code modes only.
        assert_eq!(grammar.modes[0].rules[3].bracket, Some(Bracket::Open(0)));
        assert_eq!(grammar.modes[1].rules.len(), 1);
    }

    #[test]
    fn compile_mode_shares_candidate_lists() {
        let grammar = compile(&grammar(
            r#"
            [words.w]
            [mode.main]
            rules = [{ lit = ["ab", "a"] }, { word = "w" }, { scan = "number" }]
            "#,
        ))
        .unwrap();
        let mode = &grammar.modes[0];
        let list = |byte: u8| &*mode.candidates[usize::from(mode.dispatch[usize::from(byte)])];
        assert_eq!(list(b'a').iter().map(|candidate| candidate.rule).collect::<Vec<_>>(), [0, 0, 1]);
        assert_eq!(&*list(b'a')[0].literal, b"ab");
        assert_eq!(mode.dispatch[usize::from(b'b')], mode.dispatch[usize::from(b'z')]);
        assert_eq!(list(b'5')[0].rule, 2);
        assert_eq!(mode.dispatch[usize::from(b' ')], NO_CANDIDATES);
        assert_eq!(mode.candidates.len(), 3);
    }
}
