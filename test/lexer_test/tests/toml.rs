//! The `toml` grammar over `assets/toml/`.

#[test]
fn toml() {
    lexer_test::check_grammar("toml");
}
