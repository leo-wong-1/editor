//! Every bundled grammar has its own test file here, and every language config but the
//! plain ones has a bundled grammar.

use std::path::PathBuf;

fn workspace() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

/// The file stems in `dir` with this extension, sorted.
fn stems(dir: &str, extension: &str) -> Vec<String> {
    let dir = workspace().join(dir);
    let entries = std::fs::read_dir(&dir).unwrap_or_else(|error| panic!("{}: {error}", dir.display()));
    let mut stems = entries
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.extension()? == extension).then(|| path.file_stem()?.to_str().map(str::to_owned))?
        })
        .collect::<Vec<_>>();
    stems.sort_unstable();
    stems
}

#[test]
fn every_grammar_has_a_test_file() {
    let tests = concat!(env!("CARGO_MANIFEST_DIR"), "/tests");
    let missing = stems("crates/lexer/src/grammars", "toml")
        .into_iter()
        .filter(|name| !std::path::Path::new(&format!("{tests}/{name}.rs")).exists())
        .collect::<Vec<_>>();
    assert_eq!(missing, Vec::<String>::new());
}

#[test]
fn languages_have_a_lexer_grammar_except_the_plain_ones() {
    let without = stems("crates/languages/config", "toml")
        .into_iter()
        .filter(|lang| {
            let path = workspace().join(format!("crates/languages/config/{lang}.toml"));
            let config = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            let name = config
                .lines()
                .find_map(|line| line.strip_prefix("name = "))
                .unwrap_or_else(|| panic!("{}: no name", path.display()))
                .trim_matches('"');
            lexer::grammar(name).is_none()
        })
        .collect::<Vec<_>>();
    assert_eq!(without, ["gitcommit", "gomod", "gowork"]);
}
