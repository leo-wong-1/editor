//! The `xml` grammar over `assets/xml/`.

#[test]
fn xml() {
    lexer_test::check_grammar("xml");
}
