//! The `ini` grammar over `assets/ini/`.

#[test]
fn ini() {
    lexer_test::check_grammar("ini");
}
