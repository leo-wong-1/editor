//! The `json` grammar over `assets/json/`.

#[test]
fn json() {
    lexer_test::check_grammar("json");
}
