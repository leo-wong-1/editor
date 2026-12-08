use std::iter;

use smallvec::SmallVec;

/// `Locator::between` allows inserting without renumbering; start a collection with
/// `between(min(), max())` to leave room on both sides.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Locator(SmallVec<[u64; 2]>);

impl Clone for Locator {
    fn clone(&self) -> Self {
        // We manually implement clone to avoid the overhead of SmallVec's clone implementation.
        // Using `from_slice` is faster than `clone` for SmallVec as we can use our `Copy` implementation of u64.
        Self(SmallVec::from_slice(&self.0))
    }

    fn clone_from(&mut self, source: &Self) {
        self.0.clone_from(&source.0);
    }
}

impl Locator {
    pub(crate) const fn min() -> Self {
        // SAFETY: 1 is <= 2
        Self(unsafe { SmallVec::from_const_with_len_unchecked([u64::MIN; 2], 1) })
    }

    pub(crate) const fn max() -> Self {
        // SAFETY: 1 is <= 2
        Self(unsafe { SmallVec::from_const_with_len_unchecked([u64::MAX; 2], 1) })
    }

    pub(crate) const fn min_ref() -> &'static Self {
        const { &Self::min() }
    }

    pub(crate) const fn max_ref() -> &'static Self {
        const { &Self::max() }
    }

    pub(crate) fn assign(&mut self, other: &Self) {
        self.0.resize(other.0.len(), 0);
        self.0.copy_from_slice(&other.0);
    }

    pub(crate) fn between(lhs: &Self, rhs: &Self) -> Self {
        let lhs = lhs.0.iter().copied().chain(iter::repeat(u64::MIN));
        let rhs = rhs.0.iter().copied().chain(iter::repeat(u64::MAX));
        let mut location = SmallVec::new();
        for (lhs, rhs) in lhs.zip(rhs) {
            let gap = rhs.saturating_sub(lhs);
            // This shift is essential! It optimizes for the common case of sequential typing.
            let mid = match gap >> 48 {
                // Take the slot just below `rhs` before adding a digit, so a run of backward
                // edits (held backspace) doesn't get a longer locator with every edit.
                0 if gap > 1 => rhs - 1,
                step => lhs + step,
            };
            location.push(mid);
            if mid > lhs {
                break;
            }
        }
        Self(location)
    }
}

impl Default for Locator {
    fn default() -> Self {
        Self::min()
    }
}

impl sum_tree::Item for Locator {
    type Summary = Locator;

    fn summary(&self, _cx: ()) -> Self::Summary {
        self.clone()
    }
}

impl sum_tree::KeyedItem for Locator {
    type Key = Locator;

    fn key(&self) -> Self::Key {
        self.clone()
    }
}

impl sum_tree::ContextLessSummary for Locator {
    fn zero() -> Self {
        Locator::default()
    }

    fn add_summary(&mut self, summary: &Self) {
        self.assign(summary);
    }
}

#[cfg(test)]
mod tests {
    use super::Locator;

    #[test]
    fn typing_at_cursor_stays_at_depth_2() {
        let suffix = Locator::between(&Locator::min(), &Locator::max());
        let mut prev = Locator::between(&Locator::min(), &suffix);
        assert_eq!(prev.0.len(), 1);
        for _ in 0..10_000 {
            let next = Locator::between(&prev, &suffix);
            assert!(prev < next && next < suffix);
            assert!(next.0.len() <= 2);
            prev = next;
        }
    }

    #[test]
    fn sequential_backward_edits_stay_at_depth_2() {
        let preceding = Locator::min();
        let mut prefix = Locator::between(&preceding, &Locator::max());
        for _ in 0..10_000 {
            let new_prefix = Locator::between(&preceding, &prefix);
            assert!(preceding < new_prefix && new_prefix < prefix);
            assert_eq!(new_prefix.0.len(), 1);
            let deleted = Locator::between(&new_prefix, &prefix);
            assert!(new_prefix < deleted && deleted < prefix);
            assert_eq!(deleted.0.len(), 2);
            prefix = new_prefix;
        }
    }

    #[test]
    fn between_adjacent_locators_adds_a_digit() {
        let lhs = Locator::between(&Locator::min(), &Locator::max());
        let rhs = Locator::between(&lhs, &Locator::max());
        let mid = Locator::between(&lhs, &rhs);
        assert!(lhs < mid && mid < rhs);
    }
}
