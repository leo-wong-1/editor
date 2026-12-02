//! The `yaml` grammar over `assets/yaml/`.

#[test]
fn yaml() {
    lexer_test::check_grammar("yaml");
}
