//! The `bash` grammar over `assets/bash/`.

#[test]
fn bash() {
    lexer_test::check_grammar("bash");
}
