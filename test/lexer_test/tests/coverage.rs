//! Every bundled grammar has its own test file here.

#[test]
fn every_grammar_has_a_test_file() {
    let tests = concat!(env!("CARGO_MANIFEST_DIR"), "/tests");
    let missing = lexer::grammars()
        .iter()
        .map(lexer::Grammar::name)
        .filter(|name| !std::path::Path::new(&format!("{tests}/{name}.rs")).exists());
    assert_eq!(missing.collect::<Vec<_>>(), Vec::<&str>::new());
}
