//! The `dockerfile` grammar over `assets/dockerfile/`.

#[test]
fn dockerfile() {
    lexer_test::check_grammar("dockerfile");
}
