//! The `lua` grammar over `assets/lua/`.

#[test]
fn lua() {
    lexer_test::check_grammar("lua");
}
