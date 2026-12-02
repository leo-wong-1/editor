//! Lexes the sources in `assets/<grammar>/` with that bundled grammar and compares
//! each with the token dump next to it (`<source>.tokens`).
//!
//! `LEXER_TEST_UPDATE=1 cargo test -p lexer_test` rewrites the dumps; review the diff.

use std::path::Path;
use std::path::PathBuf;

use lexer::Bracket;
use lexer::Class;

const DUMP_EXTENSION: &str = "tokens";

fn assets() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets"))
}

fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display()));
    let mut paths = entries.map(|entry| entry.expect("the entry is read").path()).collect::<Vec<_>>();
    paths.sort();
    paths
}

/// One line per token: its capture (`-` for none), its text, then what else
/// it carries (a class other than code, a bracket side, a definition). The
/// parts another grammar lexed follow, as `embed <grammar> <byte range>`.
fn dump(grammar: &lexer::Grammar, source: &str) -> String {
    let captures = lexer::captures();
    let mut out = String::new();
    let mut regions = Vec::new();
    grammar.lex_regions(
        source,
        &mut |token: lexer::Token| {
            let capture = token.capture.map_or("-", |capture| captures[usize::from(capture)]);
            out.push_str(capture);
            out.push_str(" \"");
            out.extend(source[token.start..token.end].escape_debug());
            out.push('"');
            match token.class {
                Class::Code => {}
                Class::String => out.push_str(" string"),
                Class::Comment => out.push_str(" comment"),
                Class::Text => out.push_str(" text"),
            }
            match token.bracket {
                Some(Bracket::Open(_)) => out.push_str(" open"),
                Some(Bracket::Close(_)) => out.push_str(" close"),
                None => {}
            }
            if token.definition {
                out.push_str(" def");
            }
            out.push('\n');
        },
        &mut |start, end, child| regions.push((start, end, child.name().to_owned())),
    );
    regions.sort();
    for (start, end, name) in regions {
        out.extend(["embed ", &name, " ", &start.to_string(), "..", &end.to_string(), "\n"]);
    }
    out
}

/// The first line where the dumps differ, for the failure message.
fn first_difference(expected: &str, actual: &str) -> String {
    let (mut expected, mut actual) = (expected.lines(), actual.lines());
    let mut line = 1;
    loop {
        match (expected.next(), actual.next()) {
            (Some(expected), Some(actual)) if expected == actual => line += 1,
            (None, None) => return "no difference".to_owned(),
            (expected, actual) => {
                return format!(
                    "line {line}: expected {}, got {}",
                    expected.unwrap_or("the end"),
                    actual.unwrap_or("the end")
                );
            }
        }
    }
}

/// Checks every source in `assets/<name>/` against its dump, with the grammar of that name.
pub fn check_grammar(name: &str) {
    let grammar = lexer::grammar(name).unwrap_or_else(|| panic!("no grammar named {name}"));
    assert_eq!(grammar.name(), name, "the directory is named like the grammar, not an alias");
    let update = std::env::var_os("LEXER_TEST_UPDATE").is_some();
    let mut failures = Vec::new();
    let mut cases = 0;
    for source_path in sorted_entries(&assets().join(name)) {
        if source_path.extension().is_some_and(|extension| extension == DUMP_EXTENSION) {
            continue;
        }
        cases += 1;
        let source = std::fs::read_to_string(&source_path).expect("the source is read");
        let actual = dump(grammar, &source);
        let dump_path = PathBuf::from(format!("{}.{DUMP_EXTENSION}", source_path.display()));
        if update {
            std::fs::write(&dump_path, actual).expect("the dump is written");
            continue;
        }
        let expected = std::fs::read_to_string(&dump_path).unwrap_or_default();
        if expected != actual {
            let file = source_path.strip_prefix(assets()).unwrap_or(&source_path).display().to_string();
            failures.push(format!("{file}: {}", first_difference(&expected, &actual)));
        }
    }
    assert!(cases > 0, "no sources in assets/{name}");
    assert!(failures.is_empty(), "token dumps differ (LEXER_TEST_UPDATE=1 rewrites them):\n{}", failures.join("\n"));
}
