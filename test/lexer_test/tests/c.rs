//! The `c` grammar over `assets/c/`.

#[test]
fn c() {
    lexer_test::check_grammar("c");
}
