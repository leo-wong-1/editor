//! The `sql` grammar over `assets/sql/`.

#[test]
fn sql() {
    lexer_test::check_grammar("sql");
}
