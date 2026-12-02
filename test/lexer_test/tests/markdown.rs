//! The `markdown` grammar over `assets/markdown/`.

#[test]
fn markdown() {
    lexer_test::check_grammar("markdown");
}
