//! The `accDescr` token type for grammars where `accDescr` is also a name. Port of Pele's
//! `src/diagrams/common/accDescr.ts`.

use super::tokens::ACC_DESCR;
use super::tokens::Memo;
use super::tokens::Pattern;
use super::tokens::TokenType;
use super::tokens::acc_descr_head;

/// Memoized, since lexing goes on after an unclosed `accDescr {` and each one would otherwise
/// read to the end of the text.
pub(crate) const fn acc_descr(name: &'static str) -> TokenType {
    TokenType { name, pattern: Pattern::Scan(scan), ..ACC_DESCR }
}

/// Once no closing brace is found there is none further on, so `memo[0]` records it and later
/// braced descriptions fail without rescanning.
fn scan(src: &str, at: usize, memo: &mut Memo) -> Option<usize> {
    let (end, braced) = acc_descr_head(src, at)?;
    if !braced {
        return Some(end);
    }
    if memo[0] != 0 {
        return None;
    }

    let close = src.get(end..).and_then(|rest| rest.find('}'));
    memo[0] = usize::from(close.is_none());
    close.map(|close| end + close + 1)
}
