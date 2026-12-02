//! The `css` grammar over `assets/css/`.

#[test]
fn css() {
    lexer_test::check_grammar("css");
}
