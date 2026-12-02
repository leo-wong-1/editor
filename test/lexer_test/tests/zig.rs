//! The `zig` grammar over `assets/zig/`.

#[test]
fn zig() {
    lexer_test::check_grammar("zig");
}
