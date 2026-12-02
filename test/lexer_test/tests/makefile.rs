//! The `makefile` grammar over `assets/makefile/`.

#[test]
fn makefile() {
    lexer_test::check_grammar("makefile");
}
