//! The `hcl` grammar over `assets/hcl/`.

#[test]
fn hcl() {
    lexer_test::check_grammar("hcl");
}
