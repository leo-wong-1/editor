//! The `csv` grammar over `assets/csv/`.

#[test]
fn csv() {
    lexer_test::check_grammar("csv");
}
