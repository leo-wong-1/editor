use std::cmp::Ordering;
use std::cmp::Reverse;
use std::iter;
use std::ops::Range;
use std::sync::Arc;

use anyhow::Result;
use rope::PointUtf16;
use serde::Serialize;
use sum_tree::Bias;
use sum_tree::SumTree;
use text::Anchor;
use text::FromAnchor;
use text::ToOffset;

use crate::Diagnostic;
use crate::RelatedInformation;
use crate::RelatedLocation;
use crate::range_to_lsp;

/// A set of diagnostics associated with a given buffer, provided
/// by a single language server.
///
/// The diagnostics are stored in a [`SumTree`], which allows this struct
/// to be cheaply copied, and allows for efficient retrieval of the
/// diagnostics that intersect a given range of the buffer.
#[derive(Clone, Debug)]
pub struct DiagnosticSet {
    diagnostics: SumTree<DiagnosticEntry<Anchor>>,
}

/// A single diagnostic in a set. Generic over its range type, because
/// the diagnostics are stored internally as [`Anchor`]s, but can be
/// resolved to different coordinates types like [`usize`] byte offsets or
/// [`Point`](gpui::Point)s.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DiagnosticEntry<T> {
    /// The range of the buffer where the diagnostic applies.
    pub range: Range<T>,
    /// The information about the diagnostic.
    pub diagnostic: Diagnostic,
    /// The related information the language server attached to the diagnostic. Its
    /// locations are in the same coordinates as `range`, so that they are converted
    /// and followed the same way.
    pub related_information: Option<Arc<[RelatedInformation<T>]>>,
}

impl<T> DiagnosticEntry<T> {
    pub const fn new(range: Range<T>, diagnostic: Diagnostic) -> Self {
        Self { range, diagnostic, related_information: None }
    }
}

impl<T: Clone> DiagnosticEntry<T> {
    /// Converts the entry to a different buffer coordinate type, taking the related
    /// information with it so that its locations stay in the same space as the range.
    pub fn map_coordinates<O>(self, mut map: impl FnMut(&Range<T>) -> Range<O>) -> DiagnosticEntry<O> {
        DiagnosticEntry {
            range: map(&self.range),
            related_information: self
                .related_information
                .as_ref()
                .map(|information| information.iter().map(|information| information.map_location(&mut map)).collect()),
            diagnostic: self.diagnostic,
        }
    }
}

/// A single diagnostic in a set. Generic over its range type, because
/// the diagnostics are stored internally as [`Anchor`]s, but can be
/// resolved to different coordinates types like [`usize`] byte offsets or
/// [`Point`](gpui::Point)s.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DiagnosticEntryRef<'a, T> {
    /// The range of the buffer where the diagnostic applies.
    pub range: Range<T>,
    /// The information about the diagnostic.
    pub diagnostic: &'a Diagnostic,
}

impl<T: PartialEq> PartialEq<DiagnosticEntry<T>> for DiagnosticEntryRef<'_, T> {
    fn eq(&self, other: &DiagnosticEntry<T>) -> bool {
        self.range == other.range && *self.diagnostic == other.diagnostic
    }
}

impl<T: PartialEq> PartialEq<DiagnosticEntryRef<'_, T>> for DiagnosticEntry<T> {
    fn eq(&self, other: &DiagnosticEntryRef<'_, T>) -> bool {
        self.range == other.range && self.diagnostic == *other.diagnostic
    }
}

impl<T: Clone> DiagnosticEntryRef<'_, T> {
    /// The related information is not part of a reference, so the entry is returned
    /// without it.
    pub fn to_owned(&self) -> DiagnosticEntry<T> {
        DiagnosticEntry::new(self.range.clone(), self.diagnostic.clone())
    }
}

#[derive(Clone, Debug)]
pub struct Summary {
    start: Anchor,
    end: Anchor,
    min_start: Anchor,
    max_end: Anchor,
    count: usize,
}

impl DiagnosticEntry<PointUtf16> {
    /// Returns a raw LSP diagnostic used to provide diagnostic context to LSP
    /// codeAction request. `uri` names the file this entry belongs to, which the
    /// related information of that same file is reported against.
    pub fn to_lsp_diagnostic_stub(&self, uri: &lsp_types::Uri) -> Result<lsp_types::Diagnostic> {
        let range = range_to_lsp(self.range.clone())?;

        let related_information = if let Some(information) = &self.related_information {
            let mut locations = Vec::with_capacity(information.len());
            for information in information.iter() {
                locations.push(lsp_types::DiagnosticRelatedInformation {
                    location: match &information.location {
                        RelatedLocation::InBuffer(range) => {
                            lsp_types::Location { uri: uri.clone(), range: range_to_lsp(range.clone())? }
                        }
                        RelatedLocation::InAnotherFile(location) => location.clone(),
                    },
                    message: information.message.clone(),
                });
            }
            Some(locations)
        } else {
            None
        };

        Ok(lsp_types::Diagnostic {
            range,
            code: self.diagnostic.code.clone(),
            severity: Some(self.diagnostic.severity),
            source: self.diagnostic.source.clone(),
            message: self.diagnostic.message.to_lsp_message(),
            data: self.diagnostic.data.clone(),
            related_information,
            ..Default::default()
        })
    }
}

impl DiagnosticSet {
    /// Constructs a [DiagnosticSet] from a sequence of entries in an arbitrary order.
    pub fn new<I>(iter: I, buffer: &text::BufferSnapshot) -> Self
    where
        I: IntoIterator<Item = DiagnosticEntry<PointUtf16>>,
    {
        let mut entries = iter.into_iter().collect::<Vec<_>>();
        entries.sort_unstable_by_key(|entry| (entry.range.start, Reverse(entry.range.end)));
        Self {
            diagnostics: SumTree::from_iter(
                entries.into_iter().map(|entry| {
                    entry.map_coordinates(|range| buffer.anchor_before(range.start)..buffer.anchor_before(range.end))
                }),
                buffer,
            ),
        }
    }

    /// Returns the number of diagnostics in the set.
    fn len(&self) -> usize {
        self.diagnostics.summary().count
    }
    /// Returns true when there are no diagnostics in this diagnostic set.
    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns an iterator over the diagnostic entries in the set.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &DiagnosticEntry<Anchor>> {
        self.diagnostics.iter()
    }

    /// Returns an iterator over the stored entries that intersect the given range of
    /// the buffer, with their ranges left in the buffer's own coordinates.
    pub(crate) fn entries_in_range<'a, T>(
        &'a self,
        range: Range<T>,
        buffer: &'a text::BufferSnapshot,
        inclusive: bool,
        reversed: bool,
    ) -> impl 'a + Iterator<Item = &'a DiagnosticEntry<Anchor>>
    where
        T: 'a + ToOffset,
    {
        let end_bias = if inclusive { Bias::Right } else { Bias::Left };
        let range = buffer.anchor_before(range.start)..buffer.anchor_at(range.end, end_bias);
        let mut cursor = self.diagnostics.filter::<_, ()>(buffer, {
            move |summary: &Summary| {
                let start_cmp = range.start.cmp(&summary.max_end, buffer);
                let end_cmp = range.end.cmp(&summary.min_start, buffer);
                if inclusive {
                    start_cmp <= Ordering::Equal && end_cmp >= Ordering::Equal
                } else {
                    start_cmp == Ordering::Less && end_cmp == Ordering::Greater
                }
            }
        });

        if reversed {
            cursor.prev();
        } else {
            cursor.next();
        }
        iter::from_fn({
            move || {
                let entry = cursor.item()?;
                if reversed {
                    cursor.prev();
                } else {
                    cursor.next();
                }
                Some(entry)
            }
        })
    }
}

impl sum_tree::Item for DiagnosticEntry<Anchor> {
    type Summary = Summary;

    fn summary(&self, _cx: &text::BufferSnapshot) -> Self::Summary {
        Summary {
            start: self.range.start,
            end: self.range.end,
            min_start: self.range.start,
            max_end: self.range.end,
            count: 1,
        }
    }
}

impl DiagnosticEntry<Anchor> {
    /// Converts the [DiagnosticEntry] to a different buffer coordinate type.
    pub(crate) fn resolve<'a, O: FromAnchor>(&'a self, buffer: &text::BufferSnapshot) -> DiagnosticEntryRef<'a, O> {
        DiagnosticEntryRef {
            range: O::from_anchor(&self.range.start, buffer)..O::from_anchor(&self.range.end, buffer),
            diagnostic: &self.diagnostic,
        }
    }
}

impl sum_tree::Summary for Summary {
    type Context<'a> = &'a text::BufferSnapshot;

    fn zero(buffer: &text::BufferSnapshot) -> Self {
        Self {
            start: Anchor::min_for_buffer(buffer.buffer_id()),
            end: Anchor::max_for_buffer(buffer.buffer_id()),
            min_start: Anchor::max_for_buffer(buffer.buffer_id()),
            max_end: Anchor::min_for_buffer(buffer.buffer_id()),
            count: 0,
        }
    }

    fn add_summary(&mut self, other: &Self, buffer: Self::Context<'_>) {
        if other.min_start.cmp(&self.min_start, buffer).is_lt() {
            self.min_start = other.min_start;
        }
        if other.max_end.cmp(&self.max_end, buffer).is_gt() {
            self.max_end = other.max_end;
        }
        self.start = other.start;
        self.end = other.end;
        self.count += other.count;
    }
}
