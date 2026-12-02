//! Bracket pairs of a [`BufferSnapshot`], as the lexer paired them.

use std::ops::Range;

use text::ToOffset;

use crate::BufferSnapshot;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BracketMatch {
    pub open_range: Range<usize>,
    pub close_range: Range<usize>,
}

impl BracketMatch {
    const fn bracket_ranges(self) -> (Range<usize>, Range<usize>) {
        (self.open_range, self.close_range)
    }
}

impl BufferSnapshot {
    /// The bracket pairs whose span overlaps `range`, ordered by the opening bracket.
    fn all_bracket_ranges(&self, range: Range<usize>) -> impl Iterator<Item = BracketMatch> {
        let pairs = self.lexer_tokens().map_or_else(Vec::new, |tokens| tokens.bracket_pairs(range).collect());
        pairs
            .into_iter()
            .map(|(open, close)| BracketMatch { open_range: open..open + 1, close_range: close..close + 1 })
    }

    /// Returns bracket range pairs overlapping or adjacent to `range`.
    pub fn bracket_ranges<T: ToOffset>(&self, range: Range<T>) -> impl Iterator<Item = BracketMatch> + '_ {
        // Find bracket pairs that *inclusively* contain the given range.
        let range = range.start.to_previous_offset(self)..range.end.to_next_offset(self);
        self.all_bracket_ranges(range)
    }

    /// Returns enclosing bracket ranges containing the given range.
    pub fn enclosing_bracket_ranges<T: ToOffset>(&self, range: Range<T>) -> impl Iterator<Item = BracketMatch> + '_ {
        let range = range.start.to_offset(self)..range.end.to_offset(self);
        self.bracket_ranges(range.clone())
            .filter(move |pair| pair.open_range.start <= range.start && pair.close_range.end >= range.end)
    }

    /// Returns the smallest enclosing bracket ranges containing the given range or None if no brackets contain range.
    ///
    /// Can optionally pass a range_filter to filter the ranges of brackets to consider.
    pub fn innermost_enclosing_bracket_ranges<T: ToOffset>(
        &self,
        range: Range<T>,
        range_filter: Option<&dyn Fn(Range<usize>, Range<usize>) -> bool>,
    ) -> Option<(Range<usize>, Range<usize>)> {
        self.enclosing_bracket_ranges(range)
            .filter(|pair| range_filter.is_none_or(|filter| filter(pair.open_range.clone(), pair.close_range.clone())))
            .min_by_key(|pair| pair.close_range.end - pair.open_range.start)
            .map(BracketMatch::bracket_ranges)
    }
}
