use std::cmp;
use std::ops::Range;
use std::ops::RangeInclusive;

pub trait RangeExt<T> {
    fn sorted(&self) -> Self;
    fn to_inclusive(&self) -> RangeInclusive<T>;
    fn overlaps(&self, other: &Range<T>) -> bool;
    fn contains_inclusive(&self, other: &Range<T>) -> bool;
}

impl<T: Ord + Clone> RangeExt<T> for Range<T> {
    fn sorted(&self) -> Self {
        cmp::min(&self.start, &self.end).clone()..cmp::max(&self.start, &self.end).clone()
    }

    fn to_inclusive(&self) -> RangeInclusive<T> {
        self.start.clone()..=self.end.clone()
    }

    fn overlaps(&self, other: &Range<T>) -> bool {
        self.start < other.end && other.start < self.end
    }

    fn contains_inclusive(&self, other: &Range<T>) -> bool {
        self.start <= other.start && other.end <= self.end
    }
}

impl<T: Ord + Clone> RangeExt<T> for RangeInclusive<T> {
    fn sorted(&self) -> Self {
        cmp::min(self.start(), self.end()).clone()..=cmp::max(self.start(), self.end()).clone()
    }

    fn to_inclusive(&self) -> RangeInclusive<T> {
        self.clone()
    }

    fn overlaps(&self, other: &Range<T>) -> bool {
        self.start() < &other.end && &other.start <= self.end()
    }

    fn contains_inclusive(&self, other: &Range<T>) -> bool {
        self.start() <= &other.start && &other.end <= self.end()
    }
}

#[cfg(test)]
mod tests {
    use super::RangeExt;

    #[test]
    fn sorted_orders_endpoints() {
        let (high, low) = (5, 2);
        assert_eq!(RangeExt::sorted(&(high..low)), 2..5);
        assert_eq!(RangeExt::sorted(&(low..high)), 2..5);
        assert_eq!(RangeExt::sorted(&(high..=low)), 2..=5);
    }

    #[test]
    fn to_inclusive_keeps_endpoints() {
        assert_eq!((2..5).to_inclusive(), 2..=5);
        assert_eq!((2..=5).to_inclusive(), 2..=5);
    }

    #[test]
    fn overlaps_exclusive_and_inclusive() {
        assert!((0..5).overlaps(&(4..6)));
        assert!(!(0..5).overlaps(&(5..6)));
        assert!((0..=5).overlaps(&(5..6)));
        assert!(!(0..=5).overlaps(&(6..7)));
    }

    #[test]
    fn contains_inclusive_checks_both_ends() {
        assert!((0..5).contains_inclusive(&(0..5)));
        assert!(!(0..5).contains_inclusive(&(1..6)));
        assert!((0..=5).contains_inclusive(&(1..5)));
        assert!(!(0..=5).contains_inclusive(&(1..6)));
    }
}
