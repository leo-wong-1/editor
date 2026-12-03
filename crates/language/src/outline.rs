use std::ops::Range;
use std::sync::Arc;

use gpui::HighlightStyle;
use gpui_shared_string::SharedString;
use text::ToPoint;
use theme::SyntaxTheme;

use crate::Language;

/// An outline of all the symbols contained in a buffer.
#[derive(Debug)]
pub struct Outline<T> {
    pub items: Vec<OutlineItem<T>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct OutlineItem<T> {
    pub depth: usize,
    pub range: Range<T>,
    pub selection_range: Range<T>,
    pub source_range_for_text: Range<T>,
    pub text: SharedString,
    pub highlight_ranges: Vec<(Range<usize>, HighlightStyle)>,
    pub name_ranges: Vec<Range<usize>>,
    pub body_range: Option<Range<T>>,
    pub annotation_range: Option<Range<T>>,
}

impl<T: ToPoint> OutlineItem<T> {}

impl<T> Outline<T> {
    pub(crate) const fn new(items: Vec<OutlineItem<T>>) -> Self {
        Self { items }
    }
}

pub fn highlight_ranges_from_text(
    text: &str,
    language: &Arc<Language>,
    syntax_theme: &SyntaxTheme,
) -> Vec<(Range<usize>, HighlightStyle)> {
    language
        .highlight_text(text, 0..text.len())
        .filter_map(|(range, highlight_id)| Some((range, *syntax_theme.get(highlight_id)?)))
        .collect()
}
