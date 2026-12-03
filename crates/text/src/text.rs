use std::fmt;
use std::fmt::Formatter;
use std::hash::Hash;
use std::iter;
mod anchor;
mod locator;
mod patch;
mod selection;
pub mod subscription;
mod undo_map;

use std::borrow::Cow;
use std::cmp;
use std::cmp::Ordering;
use std::cmp::Reverse;
use std::fmt::Display;
use std::num::NonZeroU64;
use std::ops::Deref;
use std::ops::Range;
use std::ops::Sub;
use std::str;
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::Duration;
use std::time::Instant;

pub use anchor::Anchor;
pub use anchor::AnchorRangeExt;
pub use anchor::OffsetRangeExt;
use anyhow::Context as _;
use clock::Lamport;
use locator::Locator;
pub use patch::Patch;
use regex::Regex;
use rope::Bytes;
use rope::Chunks;
use rope::Cursor;
use rope::OffsetUtf16;
use rope::Point;
use rope::PointUtf16;
use rope::Rope;
use rope::TextDimension;
use rope::TextSummary;
use rope::Unclipped;
use rustc_hash::FxHashMap;
pub use selection::Selection;
pub use selection::SelectionGoal;
use smallvec::SmallVec;
pub use subscription::Subscription;
pub use subscription::Topic;
use sum_tree::Bias;
use sum_tree::Dimensions;
use sum_tree::FilterCursor;
use sum_tree::SumTree;
use sum_tree::Summary as _;
use sum_tree::TreeSet;
use undo_map::UndoMap;

static LINE_SEPARATORS_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\r\n|\r").expect("Failed to create LINE_SEPARATORS_REGEX"));

/// The maximum length of a single insertion operation.
/// Fragments larger than this will be split into multiple smaller
/// fragments. This allows us to use relative `u32` offsets instead of `usize`,
/// reducing memory usage.
const MAX_INSERTION_LEN: usize = u32::MAX as usize;

pub type TransactionId = Lamport;

pub struct Buffer {
    snapshot: BufferSnapshot,
    history: History,
    lamport_clock: Lamport,
    subscriptions: Topic<usize>,
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Hash, PartialEq, PartialOrd, Ord, Eq)]
pub struct BufferId(NonZeroU64);

impl Display for BufferId {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl From<NonZeroU64> for BufferId {
    fn from(id: NonZeroU64) -> Self {
        BufferId(id)
    }
}

impl BufferId {
    /// Returns Err if `id` is outside of BufferId domain.
    pub fn new(id: u64) -> anyhow::Result<Self> {
        let id = NonZeroU64::new(id).context("Buffer id cannot be 0.")?;
        Ok(Self(id))
    }

    /// Increments this buffer id, returning the old value.
    /// So that's a post-increment operator in disguise.
    pub const fn next(&mut self) -> Self {
        let old = *self;
        self.0 = self.0.saturating_add(1);
        old
    }

    pub fn as_u64(self) -> u64 {
        self.into()
    }
}

impl From<BufferId> for u64 {
    fn from(id: BufferId) -> Self {
        id.0.get()
    }
}

#[derive(Clone)]
pub struct BufferSnapshot {
    visible_text: Rope,
    deleted_text: Rope,
    fragments: SumTree<Fragment>,
    insertions: SumTree<InsertionFragment>,
    insertion_slices: TreeSet<InsertionSlice>,
    undo_map: UndoMap,
    pub version: clock::Global,
    buffer_id: BufferId,
    line_ending: LineEnding,
}

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    transaction: Transaction,
    first_edit_at: Instant,
    last_edit_at: Instant,
    suppress_grouping: bool,
}

#[derive(Clone, Debug)]
pub struct Transaction {
    pub id: TransactionId,
    pub edit_ids: Vec<Lamport>,
    start: clock::Global,
}

impl HistoryEntry {
    pub const fn transaction_id(&self) -> TransactionId {
        self.transaction.id
    }
}

struct History {
    base_text: Rope,
    undo_stack: Vec<HistoryEntry>,
    redo_stack: Vec<HistoryEntry>,
    transaction_depth: usize,
    group_interval: Duration,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct InsertionSlice {
    edit_id: Lamport,
    insertion_id: Lamport,
    range: (u32, u32),
}

impl InsertionSlice {
    const fn from_fragment(edit_id: Lamport, fragment: &Fragment) -> Self {
        Self {
            edit_id,
            insertion_id: fragment.timestamp,
            range: (fragment.insertion_offset, fragment.insertion_offset + fragment.len),
        }
    }
}

impl History {
    pub(crate) const fn new(base_text: Rope) -> Self {
        Self {
            base_text,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            transaction_depth: 0,
            group_interval: Duration::from_millis(300),
        }
    }

    fn start_transaction(&mut self, start: clock::Global, now: Instant, clock: &mut Lamport) -> Option<TransactionId> {
        self.transaction_depth += 1;
        (self.transaction_depth == 1).then(|| {
            let id = clock.tick();
            self.undo_stack.push(HistoryEntry {
                transaction: Transaction { id, start, edit_ids: Vec::default() },
                first_edit_at: now,
                last_edit_at: now,
                suppress_grouping: false,
            });
            id
        })
    }

    fn end_transaction(&mut self, now: Instant) -> Option<&HistoryEntry> {
        assert_ne!(self.transaction_depth, 0);
        self.transaction_depth -= 1;
        if self.transaction_depth == 0 {
            if self.undo_stack.last().expect("undo stack is non-empty").transaction.edit_ids.is_empty() {
                self.undo_stack.pop();
                None
            } else {
                self.redo_stack.clear();
                let entry = self.undo_stack.last_mut().expect("undo stack is non-empty");
                entry.last_edit_at = now;
                Some(entry)
            }
        } else {
            None
        }
    }

    fn group(&mut self) -> Option<TransactionId> {
        let mut count = 0;
        let mut entries = self.undo_stack.iter();
        if let Some(mut entry) = entries.next_back() {
            while let Some(prev_entry) = entries.next_back() {
                if !prev_entry.suppress_grouping && entry.first_edit_at - prev_entry.last_edit_at < self.group_interval
                {
                    entry = prev_entry;
                    count += 1;
                } else {
                    break;
                }
            }
        }
        self.group_trailing(count)
    }

    fn group_until(&mut self, transaction_id: TransactionId) {
        for (count, entry) in self.undo_stack.iter().rev().enumerate() {
            if entry.transaction_id() == transaction_id {
                self.group_trailing(count);
                break;
            } else if entry.suppress_grouping {
                break;
            }
        }
    }

    fn group_trailing(&mut self, n: usize) -> Option<TransactionId> {
        let new_len = self.undo_stack.len() - n;
        let (entries_to_keep, entries_to_merge) = self.undo_stack.split_at_mut(new_len);
        if let Some(last_entry) = entries_to_keep.last_mut() {
            for entry in &*entries_to_merge {
                for edit_id in &entry.transaction.edit_ids {
                    last_entry.transaction.edit_ids.push(*edit_id);
                }
            }

            if let Some(entry) = entries_to_merge.last_mut() {
                last_entry.last_edit_at = entry.last_edit_at;
            }
        }

        self.undo_stack.truncate(new_len);
        self.undo_stack.last().map(|e| e.transaction.id)
    }

    fn finalize_last_transaction(&mut self) -> Option<&Transaction> {
        self.undo_stack.last_mut().map(|entry| {
            entry.transaction.edit_ids.shrink_to_fit();
            entry.suppress_grouping = true;
            &entry.transaction
        })
    }

    fn push_transaction(&mut self, transaction: Transaction, now: Instant) {
        assert_eq!(self.transaction_depth, 0);
        self.undo_stack.push(HistoryEntry {
            transaction,
            first_edit_at: now,
            last_edit_at: now,
            suppress_grouping: false,
        });
    }

    /// Differs from `push_transaction` in that it does not clear the redo
    /// stack. Intended to be used to create a parent transaction to merge
    /// potential child transactions into.
    ///
    /// The caller is responsible for removing it from the undo history using
    /// `forget_transaction` if no edits are merged into it. Otherwise, if edits
    /// are merged into this transaction, the caller is responsible for ensuring
    /// the redo stack is cleared. The easiest way to ensure the redo stack is
    /// cleared is to create transactions with the usual `start_transaction` and
    /// `end_transaction` methods and merging the resulting transactions into
    /// the transaction created by this method.
    fn push_empty_transaction(&mut self, start: clock::Global, now: Instant, clock: &mut Lamport) -> TransactionId {
        assert_eq!(self.transaction_depth, 0);
        let id = clock.tick();
        let transaction = Transaction { id, start, edit_ids: Vec::new() };
        self.undo_stack.push(HistoryEntry {
            transaction,
            first_edit_at: now,
            last_edit_at: now,
            suppress_grouping: false,
        });
        id
    }

    fn push_undo(&mut self, op_id: Lamport) {
        assert_ne!(self.transaction_depth, 0);
        let last_transaction = self.undo_stack.last_mut().expect("undo stack is non-empty");
        last_transaction.transaction.edit_ids.push(op_id);
    }

    fn pop_undo(&mut self) -> Option<&HistoryEntry> {
        assert_eq!(self.transaction_depth, 0);
        if let Some(entry) = self.undo_stack.pop() {
            self.redo_stack.push(entry);
            self.redo_stack.last()
        } else {
            None
        }
    }

    fn remove_from_undo(&mut self, transaction_id: TransactionId) -> Option<&HistoryEntry> {
        assert_eq!(self.transaction_depth, 0);

        let entry_ix = self.undo_stack.iter().rposition(|entry| entry.transaction.id == transaction_id)?;
        let entry = self.undo_stack.remove(entry_ix);
        self.redo_stack.push(entry);
        self.redo_stack.last()
    }

    fn remove_from_undo_until(&mut self, transaction_id: TransactionId) -> &[HistoryEntry] {
        assert_eq!(self.transaction_depth, 0);

        let redo_stack_start_len = self.redo_stack.len();
        if let Some(entry_ix) = self.undo_stack.iter().rposition(|entry| entry.transaction.id == transaction_id) {
            self.redo_stack.extend(self.undo_stack.drain(entry_ix..).rev());
        }
        &self.redo_stack[redo_stack_start_len..]
    }

    fn forget(&mut self, transaction_id: TransactionId) -> Option<Transaction> {
        assert_eq!(self.transaction_depth, 0);
        if let Some(entry_ix) = self.undo_stack.iter().rposition(|entry| entry.transaction.id == transaction_id) {
            Some(self.undo_stack.remove(entry_ix).transaction)
        } else if let Some(entry_ix) = self.redo_stack.iter().rposition(|entry| entry.transaction.id == transaction_id)
        {
            Some(self.redo_stack.remove(entry_ix).transaction)
        } else {
            None
        }
    }

    fn transaction(&self, transaction_id: TransactionId) -> Option<&Transaction> {
        let entry = self
            .undo_stack
            .iter()
            .rfind(|entry| entry.transaction.id == transaction_id)
            .or_else(|| self.redo_stack.iter().rfind(|entry| entry.transaction.id == transaction_id))?;
        Some(&entry.transaction)
    }

    fn transaction_mut(&mut self, transaction_id: TransactionId) -> Option<&mut Transaction> {
        let entry = self
            .undo_stack
            .iter_mut()
            .rfind(|entry| entry.transaction.id == transaction_id)
            .or_else(|| self.redo_stack.iter_mut().rfind(|entry| entry.transaction.id == transaction_id))?;
        Some(&mut entry.transaction)
    }

    fn merge_transactions(&mut self, transaction: TransactionId, destination: TransactionId) {
        if let Some(transaction) = self.forget(transaction)
            && let Some(destination) = self.transaction_mut(destination)
        {
            destination.edit_ids.extend(transaction.edit_ids);
        }
    }

    fn pop_redo(&mut self) -> Option<&HistoryEntry> {
        assert_eq!(self.transaction_depth, 0);
        if let Some(entry) = self.redo_stack.pop() {
            self.undo_stack.push(entry);
            self.undo_stack.last()
        } else {
            None
        }
    }

    fn remove_from_redo(&mut self, transaction_id: TransactionId) -> &[HistoryEntry] {
        assert_eq!(self.transaction_depth, 0);

        let undo_stack_start_len = self.undo_stack.len();
        if let Some(entry_ix) = self.redo_stack.iter().rposition(|entry| entry.transaction.id == transaction_id) {
            self.undo_stack.extend(self.redo_stack.drain(entry_ix..).rev());
        }
        &self.undo_stack[undo_stack_start_len..]
    }
}

struct Edits<'a, D: TextDimension, F: FnMut(&FragmentSummary) -> bool> {
    visible_cursor: Cursor<'a>,
    deleted_cursor: Cursor<'a>,
    fragments_cursor: Option<FilterCursor<'a, 'static, F, Fragment, FragmentTextSummary>>,
    undos: &'a UndoMap,
    since: &'a clock::Global,
    old_end: D,
    new_end: D,
    range: Range<(&'a Locator, u32)>,
    buffer_id: BufferId,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Edit<D> {
    pub old: Range<D>,
    pub new: Range<D>,
}
impl<D> Edit<D>
where
    D: PartialEq,
{
    fn is_empty(&self) -> bool {
        self.old.start == self.old.end && self.new.start == self.new.end
    }
}

impl<D, DDelta> Edit<D>
where
    D: Sub<D, Output = DDelta> + Copy,
{
    pub fn old_len(&self) -> DDelta {
        self.old.end - self.old.start
    }

    pub fn new_len(&self) -> DDelta {
        self.new.end - self.new.start
    }
}

impl<D1, D2> Edit<(D1, D2)> {
    pub fn flatten(self) -> (Edit<D1>, Edit<D2>) {
        (
            Edit { old: self.old.start.0..self.old.end.0, new: self.new.start.0..self.new.end.0 },
            Edit { old: self.old.start.1..self.old.end.1, new: self.new.start.1..self.new.end.1 },
        )
    }
}

#[derive(Eq, PartialEq, Clone, Debug)]
struct Fragment {
    id: Locator,
    timestamp: Lamport,
    insertion_offset: u32,
    len: u32,
    visible: bool,
    deletions: SmallVec<[Lamport; 2]>,
    max_undos: clock::Global,
}

#[derive(Eq, PartialEq, Clone, Debug)]
struct FragmentSummary {
    text: FragmentTextSummary,
    max_id: Locator,
    max_version: clock::Global,
}

#[derive(Copy, Default, Clone, Debug, PartialEq, Eq)]
struct FragmentTextSummary {
    visible: usize,
    deleted: usize,
}

impl<'a> sum_tree::Dimension<'a, FragmentSummary> for FragmentTextSummary {
    fn zero((): ()) -> Self {
        FragmentTextSummary::default()
    }

    fn add_summary(&mut self, summary: &'a FragmentSummary, (): ()) {
        self.visible += summary.text.visible;
        self.deleted += summary.text.deleted;
    }
}

#[derive(Eq, PartialEq, Clone, Debug)]
struct InsertionFragment {
    timestamp: Lamport,
    split_offset: u32,
    fragment_id: Locator,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct InsertionFragmentKey {
    timestamp: Lamport,
    split_offset: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct UndoOperation {
    timestamp: Lamport,
    counts: FxHashMap<Lamport, u32>,
}

/// Stores information about the indentation of a line (tabs and spaces).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LineIndent {
    tabs: u32,
    spaces: u32,
    line_blank: bool,
}

impl LineIndent {
    fn from_chunks(chunks: &mut Chunks) -> Self {
        let mut tabs = 0;
        let mut spaces = 0;
        let mut line_blank = true;

        'outer: while let Some(chunk) = chunks.peek() {
            for ch in chunk.chars() {
                if ch == '\t' {
                    tabs += 1;
                } else if ch == ' ' {
                    spaces += 1;
                } else {
                    if ch != '\n' {
                        line_blank = false;
                    }
                    break 'outer;
                }
            }

            chunks.next();
        }

        Self { tabs, spaces, line_blank }
    }

    /// Constructs a new `LineIndent` which only contains spaces.
    pub const fn spaces(spaces: u32) -> Self {
        Self { tabs: 0, spaces, line_blank: true }
    }

    /// Constructs a new `LineIndent` which only contains tabs.
    pub const fn tabs(tabs: u32) -> Self {
        Self { tabs, spaces: 0, line_blank: true }
    }

    /// Indicates whether the line is empty.
    pub const fn is_line_empty(&self) -> bool {
        self.tabs == 0 && self.spaces == 0 && self.line_blank
    }

    /// Indicates whether the line is blank (contains only whitespace).
    pub const fn is_line_blank(&self) -> bool {
        self.line_blank
    }

    /// Returns the number of indentation characters (tabs or spaces).
    pub const fn raw_len(&self) -> u32 {
        self.tabs + self.spaces
    }

    /// Returns the number of indentation characters (tabs or spaces), taking tab size into account.
    pub const fn len(&self, tab_size: u32) -> u32 {
        self.tabs * tab_size + self.spaces
    }
}

impl From<&str> for LineIndent {
    fn from(value: &str) -> Self {
        Self::from_iter(value.chars())
    }
}

impl FromIterator<char> for LineIndent {
    fn from_iter<T: IntoIterator<Item = char>>(chars: T) -> Self {
        let mut tabs = 0;
        let mut spaces = 0;
        let mut line_blank = true;
        for c in chars {
            if c == '\t' {
                tabs += 1;
            } else if c == ' ' {
                spaces += 1;
            } else {
                if c != '\n' {
                    line_blank = false;
                }
                break;
            }
        }
        Self { tabs, spaces, line_blank }
    }
}

impl Buffer {
    pub fn new(buffer_id: BufferId, base_text: impl Into<String>) -> Buffer {
        let mut base_text = base_text.into();
        let line_ending = LineEnding::detect(&base_text);
        LineEnding::normalize(&mut base_text);
        Self::new_normalized(buffer_id, line_ending, Rope::from(&*base_text))
    }

    pub fn new_normalized(buffer_id: BufferId, line_ending: LineEnding, normalized: Rope) -> Buffer {
        let history = History::new(normalized);
        let mut fragments = SumTree::new(());
        let mut insertions = SumTree::default();

        let mut lamport_clock = Lamport::new();
        let mut version = clock::Global::new();

        let visible_text = history.base_text.clone();
        if !visible_text.is_empty() {
            let insertion_timestamp = lamport_clock.tick();
            version.observe(insertion_timestamp);

            let mut insertion_offset: u32 = 0;
            let mut text_offset: usize = 0;
            let mut prev_locator = Locator::min();

            while text_offset < visible_text.len() {
                let target_end = visible_text.len().min(text_offset + MAX_INSERTION_LEN);
                let chunk_end = if target_end == visible_text.len() {
                    target_end
                } else {
                    visible_text.floor_char_boundary(target_end)
                };
                let chunk_len = chunk_end - text_offset;

                let fragment_id = Locator::between(&prev_locator, &Locator::max());
                let fragment = Fragment {
                    id: fragment_id.clone(),
                    timestamp: insertion_timestamp,
                    insertion_offset,
                    len: chunk_len as u32,
                    visible: true,
                    deletions: SmallVec::default(),
                    max_undos: clock::Global::default(),
                };
                insertions.push(InsertionFragment::new(&fragment), ());
                fragments.push(fragment, ());

                prev_locator = fragment_id;
                insertion_offset += chunk_len as u32;
                text_offset = chunk_end;
            }
        }

        Buffer {
            snapshot: BufferSnapshot {
                buffer_id,
                visible_text,
                deleted_text: Rope::new(),
                line_ending,
                fragments,
                insertions,
                version,
                undo_map: UndoMap::default(),
                insertion_slices: TreeSet::default(),
            },
            history,
            lamport_clock,
            subscriptions: Topic::default(),
        }
    }

    pub fn version(&self) -> clock::Global {
        self.version.clone()
    }

    pub const fn snapshot(&self) -> &BufferSnapshot {
        &self.snapshot
    }

    pub fn buffer_id(&self) -> BufferId {
        self.buffer_id
    }

    /// Applies `edits` and returns the id of the edit.
    pub fn edit<R, I, S, T>(&mut self, edits: R) -> Lamport
    where
        R: IntoIterator<IntoIter = I>,
        I: ExactSizeIterator<Item = (Range<S>, T)>,
        S: ToOffset,
        T: Into<Arc<str>>,
    {
        let edits = edits.into_iter().map(|(range, new_text)| (range, new_text.into()));

        self.start_transaction();
        let timestamp = self.lamport_clock.tick();
        self.apply_local_edit(edits, timestamp);

        self.history.push_undo(timestamp);
        self.snapshot.version.observe(timestamp);
        self.end_transaction();
        timestamp
    }

    fn apply_local_edit<S: ToOffset, T: Into<Arc<str>>>(
        &mut self,
        edits: impl ExactSizeIterator<Item = (Range<S>, T)>,
        timestamp: Lamport,
    ) {
        let edits: Vec<_> = edits.map(|(range, new_text)| (range.to_offset(&*self), new_text.into())).collect();
        let edits_patch = self.snapshot.apply_edit_internal(edits, timestamp);
        self.subscriptions.publish_mut(&edits_patch);
    }

    pub const fn set_line_ending(&mut self, line_ending: LineEnding) {
        self.snapshot.line_ending = line_ending;
    }

    fn fragment_ids_for_edits<'a>(&'a self, edit_ids: impl Iterator<Item = &'a Lamport>) -> Vec<&'a Locator> {
        // Get all of the insertion slices changed by the given edits.
        let mut insertion_slices = Vec::new();
        for edit_id in edit_ids {
            let insertion_slice = InsertionSlice { edit_id: *edit_id, insertion_id: Lamport::MIN, range: (0, 0) };
            let slices = self
                .snapshot
                .insertion_slices
                .iter_from(&insertion_slice)
                .take_while(|slice| slice.edit_id == *edit_id);
            insertion_slices.extend(slices);
        }
        insertion_slices.sort_unstable_by_key(|s| (s.insertion_id, s.range.0, Reverse(s.range.1)));

        // Get all of the fragments corresponding to these insertion slices.
        let mut fragment_ids = Vec::new();
        let mut insertions_cursor = self.insertions.cursor::<InsertionFragmentKey>(());
        for insertion_slice in &insertion_slices {
            let insertion_id = insertion_slice.insertion_id;
            if insertion_id != insertions_cursor.start().timestamp
                || insertion_slice.range.0 > insertions_cursor.start().split_offset
            {
                insertions_cursor.seek_forward(
                    &InsertionFragmentKey { timestamp: insertion_id, split_offset: insertion_slice.range.0 },
                    Bias::Left,
                );
            }
            while let Some(item) = insertions_cursor.item() {
                if item.timestamp != insertion_id || item.split_offset >= insertion_slice.range.1 {
                    break;
                }
                fragment_ids.push(&item.fragment_id);
                insertions_cursor.next();
            }
        }
        fragment_ids.sort_unstable();
        fragment_ids
    }

    fn apply_undo(&mut self, undo: &UndoOperation) {
        self.snapshot.undo_map.insert(undo);

        let mut edits = Patch::default();
        let mut old_fragments = self.fragments.cursor::<Dimensions<Option<&Locator>, usize>>(());
        let mut new_fragments = SumTree::new(());
        let mut new_ropes = RopeBuilder::new(self.visible_text.cursor(0), self.deleted_text.cursor(0));

        for fragment_id in self.fragment_ids_for_edits(undo.counts.keys()) {
            let preceding_fragments = old_fragments.slice(&Some(fragment_id), Bias::Left);
            new_ropes.append(preceding_fragments.summary().text);
            new_fragments.append(preceding_fragments, ());

            if let Some(fragment) = old_fragments.item() {
                let mut fragment = fragment.clone();
                let fragment_was_visible = fragment.visible;

                fragment.visible = fragment.is_visible(&self.undo_map);
                fragment.max_undos.observe(undo.timestamp);

                let old_start = old_fragments.start().1;
                let new_start = new_fragments.summary().text.visible;
                if fragment_was_visible && !fragment.visible {
                    edits.push(Edit { old: old_start..old_start + fragment.len as usize, new: new_start..new_start });
                } else if !fragment_was_visible && fragment.visible {
                    edits.push(Edit { old: old_start..old_start, new: new_start..new_start + fragment.len as usize });
                }
                new_ropes.push_fragment(&fragment, fragment_was_visible);
                new_fragments.push(fragment, ());

                old_fragments.next();
            }
        }

        let suffix = old_fragments.suffix();
        new_ropes.append(suffix.summary().text);
        new_fragments.append(suffix, ());

        drop(old_fragments);
        let (visible_text, deleted_text) = new_ropes.finish();
        self.snapshot.fragments = new_fragments;
        self.snapshot.visible_text = visible_text;
        self.snapshot.deleted_text = deleted_text;
        self.subscriptions.publish_mut(&edits);
    }

    pub fn peek_undo_stack(&self) -> Option<&HistoryEntry> {
        self.history.undo_stack.last()
    }

    pub fn peek_redo_stack(&self) -> Option<&HistoryEntry> {
        self.history.redo_stack.last()
    }

    fn start_transaction(&mut self) -> Option<TransactionId> {
        self.start_transaction_at(Instant::now())
    }

    pub fn start_transaction_at(&mut self, now: Instant) -> Option<TransactionId> {
        self.history.start_transaction(self.version.clone(), now, &mut self.lamport_clock)
    }

    fn end_transaction(&mut self) -> Option<(TransactionId, clock::Global)> {
        self.end_transaction_at(Instant::now())
    }

    pub fn end_transaction_at(&mut self, now: Instant) -> Option<(TransactionId, clock::Global)> {
        if let Some(entry) = self.history.end_transaction(now) {
            let since = entry.transaction.start.clone();
            let id = self.history.group().expect("transaction just ended");
            Some((id, since))
        } else {
            None
        }
    }

    pub fn finalize_last_transaction(&mut self) -> Option<&Transaction> {
        self.history.finalize_last_transaction()
    }

    pub fn group_until_transaction(&mut self, transaction_id: TransactionId) {
        self.history.group_until(transaction_id);
    }

    pub const fn base_text(&self) -> &Rope {
        &self.history.base_text
    }

    pub fn undo(&mut self) -> Option<TransactionId> {
        let transaction = self.history.pop_undo()?.transaction.clone();
        let transaction_id = transaction.id;
        self.undo_or_redo(transaction);
        Some(transaction_id)
    }

    pub fn undo_transaction(&mut self, transaction_id: TransactionId) -> bool {
        let Some(entry) = self.history.remove_from_undo(transaction_id) else {
            return false;
        };
        let transaction = entry.transaction.clone();
        self.undo_or_redo(transaction);
        true
    }

    /// Undoes `transaction_id` and every later transaction, returning whether any was undone.
    pub fn undo_to_transaction(&mut self, transaction_id: TransactionId) -> bool {
        let transactions = self
            .history
            .remove_from_undo_until(transaction_id)
            .iter()
            .map(|entry| entry.transaction.clone())
            .collect::<Vec<_>>();

        let undone = !transactions.is_empty();
        for transaction in transactions {
            self.undo_or_redo(transaction);
        }
        undone
    }

    pub fn forget_transaction(&mut self, transaction_id: TransactionId) -> Option<Transaction> {
        self.history.forget(transaction_id)
    }

    pub fn get_transaction(&self, transaction_id: TransactionId) -> Option<&Transaction> {
        self.history.transaction(transaction_id)
    }

    pub fn merge_transactions(&mut self, transaction: TransactionId, destination: TransactionId) {
        self.history.merge_transactions(transaction, destination);
    }

    pub fn redo(&mut self) -> Option<TransactionId> {
        let transaction = self.history.pop_redo()?.transaction.clone();
        let transaction_id = transaction.id;
        self.undo_or_redo(transaction);
        Some(transaction_id)
    }

    /// Redoes transactions up to and including `transaction_id`, returning whether any was redone.
    pub fn redo_to_transaction(&mut self, transaction_id: TransactionId) -> bool {
        let transactions = self
            .history
            .remove_from_redo(transaction_id)
            .iter()
            .map(|entry| entry.transaction.clone())
            .collect::<Vec<_>>();

        let redone = !transactions.is_empty();
        for transaction in transactions {
            self.undo_or_redo(transaction);
        }
        redone
    }

    fn undo_or_redo(&mut self, transaction: Transaction) {
        let mut counts = FxHashMap::default();
        for edit_id in transaction.edit_ids {
            counts.insert(edit_id, self.undo_map.undo_count(edit_id).saturating_add(1));
        }

        let timestamp = self.lamport_clock.tick();
        self.snapshot.version.observe(timestamp);
        self.apply_undo(&UndoOperation { timestamp, counts });
    }

    pub fn push_transaction(&mut self, transaction: Transaction, now: Instant) {
        self.history.push_transaction(transaction, now);
    }

    /// Differs from `push_transaction` in that it does not clear the redo stack.
    /// The caller responsible for
    /// Differs from `push_transaction` in that it does not clear the redo
    /// stack. Intended to be used to create a parent transaction to merge
    /// potential child transactions into.
    ///
    /// The caller is responsible for removing it from the undo history using
    /// `forget_transaction` if no edits are merged into it. Otherwise, if edits
    /// are merged into this transaction, the caller is responsible for ensuring
    /// the redo stack is cleared. The easiest way to ensure the redo stack is
    /// cleared is to create transactions with the usual `start_transaction` and
    /// `end_transaction` methods and merging the resulting transactions into
    /// the transaction created by this method.
    pub fn push_empty_transaction(&mut self, now: Instant) -> TransactionId {
        self.history.push_empty_transaction(self.version.clone(), now, &mut self.lamport_clock)
    }

    pub fn edited_ranges_for_transaction_id<D>(
        &self,
        transaction_id: TransactionId,
    ) -> impl '_ + Iterator<Item = Range<D>>
    where
        D: TextDimension,
    {
        self.history
            .transaction(transaction_id)
            .into_iter()
            .flat_map(|transaction| self.edited_ranges_for_transaction(transaction))
    }

    fn edited_ranges_for_edit_ids<'a, D>(
        &'a self,
        edit_ids: impl IntoIterator<Item = &'a Lamport>,
    ) -> impl 'a + Iterator<Item = Range<D>>
    where
        D: TextDimension,
    {
        // get fragment ranges
        let mut cursor = self.fragments.cursor::<Dimensions<Option<&Locator>, usize>>(());
        let offset_ranges =
            self.fragment_ids_for_edits(edit_ids.into_iter()).into_iter().filter_map(move |fragment_id| {
                cursor.seek_forward(&Some(fragment_id), Bias::Left);
                let fragment = cursor.item()?;
                let start_offset = cursor.start().1;
                let end_offset = start_offset + if fragment.visible { fragment.len as usize } else { 0 };
                Some(start_offset..end_offset)
            });

        // combine adjacent ranges
        let mut prev_range: Option<Range<usize>> = None;
        let disjoint_ranges = offset_ranges.map(Some).chain([None]).filter_map(move |range| {
            if let Some((range, prev_range)) = range.as_ref().zip(prev_range.as_mut())
                && prev_range.end == range.start
            {
                prev_range.end = range.end;
                return None;
            }
            let result = prev_range.clone();
            prev_range = range;
            result
        });

        // convert to the desired text dimension.
        let mut position = D::zero(());
        let mut rope_cursor = self.visible_text.cursor(0);
        disjoint_ranges.map(move |range| {
            position.add_assign(&rope_cursor.summary(range.start));
            let start = position;
            position.add_assign(&rope_cursor.summary(range.end));
            let end = position;
            start..end
        })
    }

    pub fn edited_ranges_for_transaction<'a, D>(
        &'a self,
        transaction: &'a Transaction,
    ) -> impl 'a + Iterator<Item = Range<D>>
    where
        D: TextDimension,
    {
        self.edited_ranges_for_edit_ids(&transaction.edit_ids)
    }

    pub fn subscribe(&mut self) -> Subscription<usize> {
        self.subscriptions.subscribe()
    }

    pub const fn set_group_interval(&mut self, group_interval: Duration) {
        self.history.group_interval = group_interval;
    }

    pub fn snapshot_with_edits<I, S, T>(&mut self, edits: I) -> EditedBufferSnapshot
    where
        I: IntoIterator<Item = (Range<S>, T)>,
        S: ToOffset,
        T: Into<Arc<str>>,
    {
        let mut snapshot = self.snapshot.clone();
        let base_version = self.version();
        let edits: Vec<_> =
            edits.into_iter().map(|(range, new_text)| (range.to_offset(&snapshot), new_text.into())).collect();
        if edits.is_empty() {
            return EditedBufferSnapshot { base_version, snapshot, did_edit: false };
        }
        let timestamp = self.lamport_clock.tick();
        snapshot.apply_edit_internal(edits, timestamp);
        snapshot.version.observe(timestamp);
        EditedBufferSnapshot { base_version, snapshot, did_edit: true }
    }

    pub fn fast_forward(&mut self, edited: EditedBufferSnapshot) {
        assert!(!self.version.changed_since(&edited.base_version), "buffer cannot be fast-forwarded");
        self.snapshot = edited.snapshot;
    }
}

pub struct EditedBufferSnapshot {
    pub base_version: clock::Global,
    pub snapshot: BufferSnapshot,
    pub did_edit: bool,
}

fn push_fragments_for_insertion(
    new_text: &str,
    timestamp: Lamport,
    insertion_offset: &mut u32,
    new_fragments: &mut FragmentBuilder,
    new_insertions: &mut Vec<sum_tree::Edit<InsertionFragment>>,
    insertion_slices: &mut Vec<InsertionSlice>,
    new_ropes: &mut RopeBuilder,
    next_fragment_id: &Locator,
    edit_timestamp: Lamport,
) {
    let mut text_offset = 0;
    while text_offset < new_text.len() {
        let target_end = new_text.len().min(text_offset + MAX_INSERTION_LEN);
        let chunk_end =
            if target_end == new_text.len() { target_end } else { new_text.floor_char_boundary(target_end) };
        if chunk_end == text_offset {
            break;
        }
        let chunk_len = chunk_end - text_offset;

        let fragment = Fragment {
            id: Locator::between(&new_fragments.summary().max_id, next_fragment_id),
            timestamp,
            insertion_offset: *insertion_offset,
            len: chunk_len as u32,
            deletions: SmallVec::default(),
            max_undos: clock::Global::default(),
            visible: true,
        };
        insertion_slices.push(InsertionSlice::from_fragment(edit_timestamp, &fragment));
        new_insertions.push(InsertionFragment::insert_new(&fragment));
        new_fragments.push(fragment, ());

        *insertion_offset += chunk_len as u32;
        text_offset = chunk_end;
    }
    new_ropes.push_str(new_text);
}

impl Deref for Buffer {
    type Target = BufferSnapshot;

    fn deref(&self) -> &Self::Target {
        &self.snapshot
    }
}

impl BufferSnapshot {
    fn apply_edit_internal(&mut self, edits: Vec<(Range<usize>, Arc<str>)>, timestamp: Lamport) -> Patch<usize> {
        let mut edits_patch = Patch::default();
        let mut new_insertions = Vec::new();
        let mut insertion_offset: u32 = 0;
        let mut insertion_slices = Vec::new();

        let mut edits = edits.into_iter().peekable();

        if edits.peek().is_none() {
            return edits_patch;
        }

        let mut new_ropes = RopeBuilder::new(self.visible_text.cursor(0), self.deleted_text.cursor(0));
        let mut old_fragments = self.fragments.cursor::<FragmentTextSummary>(());
        let mut new_fragments =
            FragmentBuilder::new(old_fragments.slice(&edits.peek().expect("edits are non-empty").0.start, Bias::Right));
        new_ropes.append(new_fragments.summary().text);

        let mut fragment_start = old_fragments.start().visible;
        for (range, new_text) in edits {
            let new_text: Arc<str> = LineEnding::normalize_arc(new_text);
            let fragment_end = old_fragments.end().visible;

            if fragment_end < range.start {
                if fragment_start > old_fragments.start().visible {
                    if fragment_end > fragment_start {
                        let mut suffix = old_fragments.item().expect("fragment exists at cursor").clone();
                        suffix.len = (fragment_end - fragment_start) as u32;
                        suffix.insertion_offset += (fragment_start - old_fragments.start().visible) as u32;
                        new_insertions.push(InsertionFragment::insert_new(&suffix));
                        new_ropes.push_fragment(&suffix, suffix.visible);
                        new_fragments.push(suffix, ());
                    }
                    old_fragments.next();
                }

                let slice = old_fragments.slice(&range.start, Bias::Right);
                new_ropes.append(slice.summary().text);
                new_fragments.append(slice, ());
                fragment_start = old_fragments.start().visible;
            }

            if fragment_start < range.start {
                let mut prefix = old_fragments.item().expect("fragment exists at cursor").clone();
                prefix.len = (range.start - fragment_start) as u32;
                prefix.insertion_offset += (fragment_start - old_fragments.start().visible) as u32;
                prefix.id = Locator::between(&new_fragments.summary().max_id, &prefix.id);
                new_insertions.push(InsertionFragment::insert_new(&prefix));
                new_ropes.push_fragment(&prefix, prefix.visible);
                new_fragments.push(prefix, ());
                fragment_start = range.start;
            }

            if !new_text.is_empty() {
                let new_start = new_fragments.summary().text.visible;

                let next_fragment_id = old_fragments.item().map_or(Locator::max_ref(), |old_fragment| &old_fragment.id);
                push_fragments_for_insertion(
                    new_text.as_ref(),
                    timestamp,
                    &mut insertion_offset,
                    &mut new_fragments,
                    &mut new_insertions,
                    &mut insertion_slices,
                    &mut new_ropes,
                    next_fragment_id,
                    timestamp,
                );
                edits_patch
                    .push(Edit { old: fragment_start..fragment_start, new: new_start..new_start + new_text.len() });
            }

            while fragment_start < range.end {
                let fragment = old_fragments.item().expect("fragment exists at cursor");
                let fragment_end = old_fragments.end().visible;
                let mut intersection = fragment.clone();
                let intersection_end = cmp::min(range.end, fragment_end);
                if fragment.visible {
                    intersection.len = (intersection_end - fragment_start) as u32;
                    intersection.insertion_offset += (fragment_start - old_fragments.start().visible) as u32;
                    intersection.id = Locator::between(&new_fragments.summary().max_id, &intersection.id);
                    intersection.deletions.push(timestamp);
                    intersection.visible = false;
                }
                if intersection.len > 0 {
                    if fragment.visible && !intersection.visible {
                        let new_start = new_fragments.summary().text.visible;
                        edits_patch.push(Edit { old: fragment_start..intersection_end, new: new_start..new_start });
                        insertion_slices.push(InsertionSlice::from_fragment(timestamp, &intersection));
                    }
                    new_insertions.push(InsertionFragment::insert_new(&intersection));
                    new_ropes.push_fragment(&intersection, fragment.visible);
                    new_fragments.push(intersection, ());
                    fragment_start = intersection_end;
                }
                if fragment_end <= range.end {
                    old_fragments.next();
                }
            }
        }

        if fragment_start > old_fragments.start().visible {
            let fragment_end = old_fragments.end().visible;
            if fragment_end > fragment_start {
                let mut suffix = old_fragments.item().expect("fragment exists at cursor").clone();
                suffix.len = (fragment_end - fragment_start) as u32;
                suffix.insertion_offset += (fragment_start - old_fragments.start().visible) as u32;
                new_insertions.push(InsertionFragment::insert_new(&suffix));
                new_ropes.push_fragment(&suffix, suffix.visible);
                new_fragments.push(suffix, ());
            }
            old_fragments.next();
        }

        let suffix = old_fragments.suffix();
        new_ropes.append(suffix.summary().text);
        new_fragments.append(suffix, ());
        let (visible_text, deleted_text) = new_ropes.finish();
        drop(old_fragments);

        self.fragments = new_fragments.into_sum_tree(());
        self.insertions.edit(new_insertions, ());
        self.visible_text = visible_text;
        self.deleted_text = deleted_text;
        self.insertion_slices.extend(insertion_slices);
        edits_patch
    }

    pub const fn as_rope(&self) -> &Rope {
        &self.visible_text
    }

    pub fn rope_for_version(&self, version: &clock::Global) -> Rope {
        let mut rope = Rope::new();

        let mut cursor = self
            .fragments
            .filter::<_, FragmentTextSummary>((), move |summary| !version.observed_all(&summary.max_version));
        cursor.next();

        let mut visible_cursor = self.visible_text.cursor(0);
        let mut deleted_cursor = self.deleted_text.cursor(0);

        while let Some(fragment) = cursor.item() {
            if cursor.start().visible > visible_cursor.offset() {
                let text = visible_cursor.slice(cursor.start().visible);
                rope.append(text);
            }

            if fragment.was_visible(version, &self.undo_map) {
                if fragment.visible {
                    let text = visible_cursor.slice(cursor.end().visible);
                    rope.append(text);
                } else {
                    deleted_cursor.seek_forward(cursor.start().deleted);
                    let text = deleted_cursor.slice(cursor.end().deleted);
                    rope.append(text);
                }
            } else if fragment.visible {
                visible_cursor.seek_forward(cursor.end().visible);
            }

            cursor.next();
        }

        if cursor.start().visible > visible_cursor.offset() {
            let text = visible_cursor.slice(cursor.start().visible);
            rope.append(text);
        }

        rope
    }

    pub const fn buffer_id(&self) -> BufferId {
        self.buffer_id
    }

    pub fn row_count(&self) -> u32 {
        self.max_point().row + 1
    }

    pub fn len(&self) -> usize {
        self.visible_text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn chars(&self) -> impl Iterator<Item = char> + '_ {
        self.chars_at(0)
    }

    pub fn chars_for_range<T: ToOffset>(&self, range: Range<T>) -> impl Iterator<Item = char> + '_ {
        self.text_for_range(range).flat_map(str::chars)
    }

    pub fn contains_str_at<T>(&self, position: T, needle: &str) -> bool
    where
        T: ToOffset,
    {
        let position = position.to_offset(self);
        position == self.clip_offset(position, Bias::Left)
            && self.bytes_in_range(position..self.len()).flatten().copied().take(needle.len()).eq(needle.bytes())
    }

    pub fn text(&self) -> String {
        self.visible_text.to_string()
    }

    pub fn text_with_line_endings(&self) -> String {
        chunks_with_line_ending(&self.visible_text, self.line_ending).collect()
    }

    pub const fn line_ending(&self) -> LineEnding {
        self.line_ending
    }

    pub fn text_summary(&self) -> TextSummary {
        self.visible_text.summary()
    }

    pub fn max_point(&self) -> Point {
        self.visible_text.max_point()
    }

    pub fn max_point_utf16(&self) -> PointUtf16 {
        self.visible_text.max_point_utf16()
    }

    pub fn point_to_offset(&self, point: Point) -> usize {
        self.visible_text.point_to_offset(point)
    }

    pub fn point_to_offset_utf16(&self, point: Point) -> OffsetUtf16 {
        self.visible_text.point_to_offset_utf16(point)
    }

    pub fn point_utf16_to_offset_utf16(&self, point: PointUtf16) -> OffsetUtf16 {
        self.visible_text.point_utf16_to_offset_utf16(point)
    }

    pub fn point_utf16_to_offset(&self, point: PointUtf16) -> usize {
        self.visible_text.point_utf16_to_offset(point)
    }

    fn unclipped_point_utf16_to_offset(&self, point: Unclipped<PointUtf16>) -> usize {
        self.visible_text.unclipped_point_utf16_to_offset(point)
    }

    fn unclipped_point_utf16_to_point(&self, point: Unclipped<PointUtf16>) -> Point {
        self.visible_text.unclipped_point_utf16_to_point(point)
    }

    pub fn offset_utf16_to_offset(&self, offset: OffsetUtf16) -> usize {
        self.visible_text.offset_utf16_to_offset(offset)
    }

    pub fn offset_to_offset_utf16(&self, offset: usize) -> OffsetUtf16 {
        self.visible_text.offset_to_offset_utf16(offset)
    }

    pub fn offset_to_point(&self, offset: usize) -> Point {
        self.visible_text.offset_to_point(offset)
    }

    pub fn offset_to_point_utf16(&self, offset: usize) -> PointUtf16 {
        self.visible_text.offset_to_point_utf16(offset)
    }

    pub fn point_to_point_utf16(&self, point: Point) -> PointUtf16 {
        self.visible_text.point_to_point_utf16(point)
    }

    pub fn point_utf16_to_point(&self, point: PointUtf16) -> Point {
        self.visible_text.point_utf16_to_point(point)
    }

    pub const fn version(&self) -> &clock::Global {
        &self.version
    }

    pub fn chars_at<T: ToOffset>(&self, position: T) -> impl Iterator<Item = char> + '_ {
        let offset = position.to_offset(self);
        self.visible_text.chars_at(offset)
    }

    pub fn reversed_chars_at<T: ToOffset>(&self, position: T) -> impl Iterator<Item = char> + '_ {
        let offset = position.to_offset(self);
        self.visible_text.reversed_chars_at(offset)
    }

    pub fn reversed_chunks_in_range<T: ToOffset>(&self, range: Range<T>) -> Chunks<'_> {
        let range = range.start.to_offset(self)..range.end.to_offset(self);
        self.visible_text.reversed_chunks_in_range(range)
    }

    pub fn bytes_in_range<T: ToOffset>(&self, range: Range<T>) -> Bytes<'_> {
        let start = range.start.to_offset(self);
        let end = range.end.to_offset(self);
        self.visible_text.bytes_in_range(start..end)
    }

    pub fn reversed_bytes_in_range<T: ToOffset>(&self, range: Range<T>) -> Bytes<'_> {
        let start = range.start.to_offset(self);
        let end = range.end.to_offset(self);
        self.visible_text.reversed_bytes_in_range(start..end)
    }

    pub fn text_for_range<T: ToOffset>(&self, range: Range<T>) -> Chunks<'_> {
        let start = range.start.to_offset(self);
        let end = range.end.to_offset(self);
        self.visible_text.chunks_in_range(start..end)
    }

    pub fn line_len(&self, row: u32) -> u32 {
        let row_start_offset = Point::new(row, 0).to_offset(self);
        let row_end_offset =
            if row >= self.max_point().row { self.len() } else { Point::new(row + 1, 0).to_previous_offset(self) };
        (row_end_offset - row_start_offset) as u32
    }

    /// A function to convert character offsets from e.g. user's `go.mod:22:33` input into byte-offset Point columns.
    pub fn point_from_external_input(&self, row: u32, characters: u32) -> Point {
        const MAX_BYTES_IN_UTF_8: u32 = 4;

        let row = row.min(self.max_point().row);
        let start = Point::new(row, 0);
        let end = self
            .clip_point(Point::new(row, characters.saturating_mul(MAX_BYTES_IN_UTF_8).saturating_add(1)), Bias::Right);
        let range = start..end;
        let mut point = range.start;
        let mut remaining_columns = characters;

        for chunk in self.text_for_range(range) {
            for character in chunk.chars() {
                if remaining_columns == 0 {
                    return point;
                }
                remaining_columns -= 1;
                point.column += character.len_utf8() as u32;
            }
        }
        point
    }

    pub fn line_indents_in_row_range(&self, row_range: Range<u32>) -> impl Iterator<Item = (u32, LineIndent)> + '_ {
        let start = Point::new(row_range.start, 0).to_offset(self);
        let end = Point::new(row_range.end, self.line_len(row_range.end)).to_offset(self);

        let mut chunks = self.as_rope().chunks_in_range(start..end);
        let mut row = row_range.start;
        let mut done = false;
        iter::from_fn(move || {
            if done {
                None
            } else {
                let indent = (row, LineIndent::from_chunks(&mut chunks));
                done = !chunks.next_line();
                row += 1;
                Some(indent)
            }
        })
    }

    /// Returns the line indents in the given row range, exclusive of end row, in reversed order.
    pub fn reversed_line_indents_in_row_range(
        &self,
        row_range: Range<u32>,
    ) -> impl Iterator<Item = (u32, LineIndent)> + '_ {
        let start = Point::new(row_range.start, 0).to_offset(self);

        let (end_point, end) = if row_range.end > row_range.start {
            let end_point = Point::new(row_range.end - 1, self.line_len(row_range.end - 1));
            (end_point, end_point.to_offset(self))
        } else {
            (Point::new(row_range.start, 0), start)
        };

        let mut chunks = self.as_rope().chunks_in_range(start..end);
        // Move the cursor to the start of the last line if it's not empty.
        chunks.seek(end);
        if end_point.column > 0 {
            chunks.prev_line();
        }

        let mut row = end_point.row;
        let mut done = false;
        iter::from_fn(move || {
            if done {
                None
            } else {
                let initial_offset = chunks.offset();
                let indent = (row, LineIndent::from_chunks(&mut chunks));
                if chunks.offset() > initial_offset {
                    chunks.prev_line();
                }
                done = !chunks.prev_line();
                if !done {
                    row -= 1;
                }

                Some(indent)
            }
        })
    }

    pub fn line_indent_for_row(&self, row: u32) -> LineIndent {
        LineIndent::from_iter(self.chars_at(Point::new(row, 0)))
    }

    pub fn is_line_blank(&self, row: u32) -> bool {
        self.text_for_range(Point::new(row, 0)..Point::new(row, self.line_len(row)))
            .all(|chunk| chunk.matches(|c: char| !c.is_whitespace()).next().is_none())
    }

    pub fn text_summary_for_range<D, O: ToOffset>(&self, range: Range<O>) -> D
    where
        D: TextDimension,
    {
        self.visible_text.cursor(range.start.to_offset(self)).summary(range.end.to_offset(self))
    }

    pub fn summaries_for_anchors<'a, D, A>(&'a self, anchors: A) -> impl 'a + Iterator<Item = D>
    where
        D: 'a + TextDimension,
        A: 'a + IntoIterator<Item = Anchor>,
    {
        let anchors = anchors.into_iter();
        self.summaries_for_anchors_with_payload::<D, _, ()>(anchors.map(|a| (a, ()))).map(|d| d.0)
    }

    pub fn summaries_for_anchors_with_payload<'a, D, A, T>(&'a self, anchors: A) -> impl 'a + Iterator<Item = (D, T)>
    where
        D: 'a + TextDimension,
        A: 'a + IntoIterator<Item = (Anchor, T)>,
    {
        self.summaries_for_anchors_with_payload_impl::<D, A, T, false>(anchors)
    }

    fn summaries_for_anchors_with_payload_impl<'a, D, A, T, const ALLOW_BACKWARDS: bool>(
        &'a self,
        anchors: A,
    ) -> impl 'a + Iterator<Item = (D, T)>
    where
        D: 'a + TextDimension,
        A: 'a + IntoIterator<Item = (Anchor, T)>,
    {
        let anchors = anchors.into_iter();
        let mut fragment_cursor = self.fragments.cursor::<Dimensions<Option<&Locator>, usize>>(());
        let mut text_cursor = self.visible_text.cursor(0);
        let mut position = D::zero(());

        anchors.map(move |(anchor, payload)| {
            if anchor.is_min() {
                return (D::zero(()), payload);
            } else if anchor.is_max() {
                return (D::from_text_summary(&self.visible_text.summary()), payload);
            }

            let Some(insertion) = self.try_find_fragment(&anchor) else {
                panic!(
                    "invalid insertion for buffer {}@{:?} with anchor {:?}",
                    self.buffer_id(),
                    self.version,
                    anchor
                );
            };
            // TODO verbose debug because we are seeing is_max return false unexpectedly,
            // remove this once that is understood and fixed
            assert_eq!(
                insertion.timestamp,
                anchor.timestamp(),
                "invalid insertion for buffer {}@{:?}. anchor: {:?}, {:?}, {:?}, {:?}. timestamp: {:?}, offset: {:?}, bias: {:?}",
                self.buffer_id(),
                self.version,
                anchor.timestamp.value,
                anchor.offset,
                anchor.bias,
                anchor.buffer_id,
                anchor.timestamp() == Lamport::MAX,
                anchor.offset == u32::MAX,
                anchor.bias == Bias::Right,
            );

            let fragment_id = Some(&insertion.fragment_id);
            // The cursor's start locator belongs to the preceding fragment.
            if ALLOW_BACKWARDS && fragment_id <= fragment_cursor.start().0 {
                fragment_cursor.seek(&fragment_id, Bias::Left);
            } else {
                fragment_cursor.seek_forward(&fragment_id, Bias::Left);
            }
            let fragment = fragment_cursor.item().expect("fragment exists at cursor");
            let mut fragment_offset = fragment_cursor.start().1;
            if fragment.visible {
                fragment_offset += (anchor.offset - insertion.split_offset) as usize;
            }

            if ALLOW_BACKWARDS && fragment_offset < text_cursor.offset() {
                text_cursor = self.visible_text.cursor(0);
                position = D::zero(());
            }
            position.add_assign(&text_cursor.summary(fragment_offset));
            (position, payload)
        })
    }

    pub fn summary_for_anchor<D>(&self, anchor: &Anchor) -> D
    where
        D: TextDimension,
    {
        if anchor.is_min() {
            D::zero(())
        } else if anchor.is_max() {
            D::from_text_summary(&self.visible_text.summary())
        } else {
            self.text_summary_for_range(0..self.offset_for_anchor(anchor))
        }
    }

    pub fn offset_for_anchor(&self, anchor: &Anchor) -> usize {
        if anchor.is_min() {
            0
        } else if anchor.is_max() {
            self.visible_text.len()
        } else {
            let item = self.try_find_fragment(anchor);
            let Some(insertion) = item.filter(|insertion| insertion.timestamp == anchor.timestamp()) else {
                self.panic_bad_anchor(anchor);
            };

            let (start, _, item) = self.fragments.find::<Dimensions<Option<&Locator>, usize>, _>(
                (),
                &Some(&insertion.fragment_id),
                Bias::Left,
            );
            let fragment = item.expect("insertion fragment exists");
            let mut fragment_offset = start.1;
            if fragment.visible {
                fragment_offset += (anchor.offset - insertion.split_offset) as usize;
            }
            fragment_offset
        }
    }

    #[cold]
    fn panic_bad_anchor(&self, anchor: &Anchor) -> ! {
        if anchor.buffer_id != self.buffer_id {
            panic!(
                "invalid anchor - buffer id does not match: anchor {anchor:?}; buffer id: {}, version: {:?}",
                self.buffer_id, self.version
            );
        } else if !self.version.observed(anchor.timestamp()) {
            panic!("invalid anchor - snapshot has not observed lamport: {:?}; version: {:?}", anchor, self.version);
        }
        panic!("invalid anchor {:?}. buffer id: {}, version: {:?}", anchor, self.buffer_id, self.version);
    }

    fn fragment_id_for_anchor(&self, anchor: &Anchor) -> &Locator {
        self.try_fragment_id_for_anchor(anchor).unwrap_or_else(|| self.panic_bad_anchor(anchor))
    }

    fn try_fragment_id_for_anchor(&self, anchor: &Anchor) -> Option<&Locator> {
        if anchor.is_min() {
            Some(Locator::min_ref())
        } else if anchor.is_max() {
            Some(Locator::max_ref())
        } else {
            let item = self.try_find_fragment(anchor);
            item.map(|insertion| &insertion.fragment_id)
        }
    }

    fn try_find_fragment(&self, anchor: &Anchor) -> Option<&InsertionFragment> {
        let anchor_key = InsertionFragmentKey { timestamp: anchor.timestamp(), split_offset: anchor.offset };
        match self.insertions.find_with_prev::<InsertionFragmentKey, _>((), &anchor_key, anchor.bias) {
            (_, _, Some((prev, insertion))) => {
                let comparison = sum_tree::KeyedItem::key(insertion).cmp(&anchor_key);
                if comparison == Ordering::Greater
                    || (anchor.bias == Bias::Left && comparison == Ordering::Equal && anchor.offset > 0)
                {
                    prev
                } else {
                    Some(insertion)
                }
            }
            _ => self.insertions.last(),
        }
    }

    /// Returns an anchor range for the given input position range that is anchored to the text in the range.
    pub fn anchor_range_inside<T: ToOffset>(&self, position: Range<T>) -> Range<Anchor> {
        self.anchor_after(position.start)..self.anchor_before(position.end)
    }

    /// Returns an anchor range for the given input position range that is anchored to the text before and after.
    pub fn anchor_range_outside<T: ToOffset>(&self, position: Range<T>) -> Range<Anchor> {
        self.anchor_before(position.start)..self.anchor_after(position.end)
    }

    /// Returns an anchor for the given input position that is anchored to the text before the position.
    pub fn anchor_before<T: ToOffset>(&self, position: T) -> Anchor {
        self.anchor_at(position, Bias::Left)
    }

    /// Returns an anchor for the given input position that is anchored to the text after the position.
    pub fn anchor_after<T: ToOffset>(&self, position: T) -> Anchor {
        self.anchor_at(position, Bias::Right)
    }

    pub fn anchor_at<T: ToOffset>(&self, position: T, bias: Bias) -> Anchor {
        self.anchor_at_offset(position.to_offset(self), bias)
    }

    fn anchor_at_offset(&self, mut offset: usize, bias: Bias) -> Anchor {
        if bias == Bias::Left && offset == 0 {
            Anchor::min_for_buffer(self.buffer_id)
        } else if bias == Bias::Right && offset >= self.len() {
            Anchor::max_for_buffer(self.buffer_id)
        } else {
            if !self.visible_text.assert_char_boundary::<false>(offset) {
                offset = match bias {
                    Bias::Left => self.visible_text.floor_char_boundary(offset),
                    Bias::Right => self.visible_text.ceil_char_boundary(offset),
                };
            }
            let (start, _, item) = self.fragments.find::<usize, _>((), &offset, bias);
            let Some(fragment) = item else {
                // We got a bad offset, likely out of bounds
                log::error!("Failed to find fragment at offset {} (len: {})", offset, self.len());
                return Anchor::max_for_buffer(self.buffer_id);
            };
            let overshoot = offset - start;
            Anchor::new(fragment.timestamp, fragment.insertion_offset + overshoot as u32, bias, self.buffer_id)
        }
    }

    pub fn can_resolve(&self, anchor: &Anchor) -> bool {
        self.buffer_id == anchor.buffer_id
            && (anchor.is_min() || anchor.is_max() || self.version.observed(anchor.timestamp()))
    }

    pub fn clip_offset(&self, offset: usize, bias: Bias) -> usize {
        self.visible_text.clip_offset(offset, bias)
    }

    pub fn clip_point(&self, point: Point, bias: Bias) -> Point {
        self.visible_text.clip_point(point, bias)
    }

    pub fn clip_offset_utf16(&self, offset: OffsetUtf16, bias: Bias) -> OffsetUtf16 {
        self.visible_text.clip_offset_utf16(offset, bias)
    }

    pub fn clip_point_utf16(&self, point: Unclipped<PointUtf16>, bias: Bias) -> PointUtf16 {
        self.visible_text.clip_point_utf16(point, bias)
    }

    pub fn edits_since<'a, D>(&'a self, since: &'a clock::Global) -> impl 'a + Iterator<Item = Edit<D>>
    where
        D: TextDimension + Ord,
    {
        self.edits_since_in_range(since, Anchor::min_for_buffer(self.buffer_id)..Anchor::max_for_buffer(self.buffer_id))
    }

    pub fn anchored_edits_since<'a, D>(
        &'a self,
        since: &'a clock::Global,
    ) -> impl 'a + Iterator<Item = (Edit<D>, Range<Anchor>)>
    where
        D: TextDimension + Ord,
    {
        self.anchored_edits_since_in_range(
            since,
            Anchor::min_for_buffer(self.buffer_id)..Anchor::max_for_buffer(self.buffer_id),
        )
    }

    pub fn edits_since_in_range<'a, D>(
        &'a self,
        since: &'a clock::Global,
        range: Range<Anchor>,
    ) -> impl 'a + Iterator<Item = Edit<D>>
    where
        D: TextDimension + Ord,
    {
        self.anchored_edits_since_in_range(since, range).map(|item| item.0)
    }

    #[allow(
        clippy::iter_on_empty_collections,
        clippy::iter_on_single_items,
        reason = "both branches must return the same iterator type"
    )]
    pub fn anchored_edits_since_in_range<'a, D>(
        &'a self,
        since: &'a clock::Global,
        range: Range<Anchor>,
    ) -> impl 'a + Iterator<Item = (Edit<D>, Range<Anchor>)>
    where
        D: TextDimension + Ord,
    {
        if *since == self.version {
            return None.into_iter().flatten();
        }
        let mut cursor = self.fragments.filter((), move |summary| !since.observed_all(&summary.max_version));
        cursor.next();
        let fragments_cursor = Some(cursor);
        let start_fragment_id = self.fragment_id_for_anchor(&range.start);
        let (start, _, item) = self.fragments.find::<Dimensions<Option<&Locator>, FragmentTextSummary>, _>(
            (),
            &Some(start_fragment_id),
            Bias::Left,
        );
        let mut visible_start = start.1.visible;
        let mut deleted_start = start.1.deleted;
        if let Some(fragment) = item {
            let overshoot = (range.start.offset - fragment.insertion_offset) as usize;
            if fragment.visible {
                visible_start += overshoot;
            } else {
                deleted_start += overshoot;
            }
        }
        let end_fragment_id = self.fragment_id_for_anchor(&range.end);

        Some(Edits {
            visible_cursor: self.visible_text.cursor(visible_start),
            deleted_cursor: self.deleted_text.cursor(deleted_start),
            fragments_cursor,
            undos: &self.undo_map,
            since,
            old_end: D::zero(()),
            new_end: D::zero(()),
            range: (start_fragment_id, range.start.offset)..(end_fragment_id, range.end.offset),
            buffer_id: self.buffer_id,
        })
        .into_iter()
        .flatten()
    }

    pub fn has_edits_since_in_range(&self, since: &clock::Global, range: Range<Anchor>) -> bool {
        if *since != self.version {
            let start_fragment_id = self.fragment_id_for_anchor(&range.start);
            let end_fragment_id = self.fragment_id_for_anchor(&range.end);
            let mut cursor =
                self.fragments.filter::<_, usize>((), move |summary| !since.observed_all(&summary.max_version));
            cursor.next();
            while let Some(fragment) = cursor.item() {
                if fragment.id > *end_fragment_id {
                    break;
                }
                if fragment.id > *start_fragment_id {
                    let was_visible = fragment.was_visible(since, &self.undo_map);
                    let is_visible = fragment.visible;
                    if was_visible != is_visible {
                        return true;
                    }
                }
                cursor.next();
            }
        }
        false
    }

    pub fn has_edits_since(&self, since: &clock::Global) -> bool {
        if *since != self.version {
            let mut cursor =
                self.fragments.filter::<_, usize>((), move |summary| !since.observed_all(&summary.max_version));
            cursor.next();
            while let Some(fragment) = cursor.item() {
                let was_visible = fragment.was_visible(since, &self.undo_map);
                let is_visible = fragment.visible;
                if was_visible != is_visible {
                    return true;
                }
                cursor.next();
            }
        }
        false
    }
}

/// A chunk of fragments accumulated by [`FragmentBuilder`]. `Tree` chunks are
/// subtrees sliced off the previous fragment tree and are kept intact so they
/// continue to share nodes with it; `Loose` chunks batch individually pushed
/// fragments so they can be turned into a subtree in one shot.
enum FragmentChunk {
    Tree(SumTree<Fragment>),
    Loose(Vec<Fragment>),
}

struct FragmentBuilder {
    chunks: Vec<FragmentChunk>,
    summary: FragmentSummary,
}

impl FragmentBuilder {
    fn new(init: SumTree<Fragment>) -> Self {
        let summary = init.summary().clone();
        let mut chunks = Vec::new();
        if !init.is_empty() {
            chunks.push(FragmentChunk::Tree(init));
        }
        Self { chunks, summary }
    }
    fn append(&mut self, items: SumTree<Fragment>, (): ()) {
        if !items.is_empty() {
            self.summary.add_summary(items.summary(), ());
            self.chunks.push(FragmentChunk::Tree(items));
        }
    }
    fn push(&mut self, fragment: Fragment, (): ()) {
        self.summary.add_summary(&sum_tree::Item::summary(&fragment, ()), ());
        match self.chunks.last_mut() {
            Some(FragmentChunk::Loose(fragments)) => fragments.push(fragment),
            _ => self.chunks.push(FragmentChunk::Loose(vec![fragment])),
        }
    }
    fn into_sum_tree(self, (): ()) -> SumTree<Fragment> {
        // Appending a `Tree` chunk only touches the right spine and grafts the
        // subtree by cloning `Arc`s, so the untouched regions stay shared with
        // the previous fragment tree. `Loose` runs (newly inserted or rewritten
        // fragments) are built in one pass.
        let mut tree = SumTree::new(());
        for chunk in self.chunks {
            match chunk {
                FragmentChunk::Tree(subtree) => tree.append(subtree, ()),
                FragmentChunk::Loose(fragments) => tree.append(SumTree::from_iter(fragments, ()), ()),
            }
        }
        tree
    }
    const fn summary(&self) -> &FragmentSummary {
        &self.summary
    }
}

struct RopeBuilder<'a> {
    old_visible_cursor: Cursor<'a>,
    old_deleted_cursor: Cursor<'a>,
    new_visible: Rope,
    new_deleted: Rope,
}

impl<'a> RopeBuilder<'a> {
    fn new(old_visible_cursor: Cursor<'a>, old_deleted_cursor: Cursor<'a>) -> Self {
        Self { old_visible_cursor, old_deleted_cursor, new_visible: Rope::new(), new_deleted: Rope::new() }
    }

    fn append(&mut self, len: FragmentTextSummary) {
        self.push(len.visible, true, true);
        self.push(len.deleted, false, false);
    }

    fn push_fragment(&mut self, fragment: &Fragment, was_visible: bool) {
        self.push(fragment.len as usize, was_visible, fragment.visible);
    }

    fn push(&mut self, len: usize, was_visible: bool, is_visible: bool) {
        let text = if was_visible {
            self.old_visible_cursor.slice(self.old_visible_cursor.offset() + len)
        } else {
            self.old_deleted_cursor.slice(self.old_deleted_cursor.offset() + len)
        };
        if is_visible {
            self.new_visible.append(text);
        } else {
            self.new_deleted.append(text);
        }
    }

    fn push_str(&mut self, text: &str) {
        self.new_visible.push(text);
    }

    fn finish(mut self) -> (Rope, Rope) {
        self.new_visible.append(self.old_visible_cursor.suffix());
        self.new_deleted.append(self.old_deleted_cursor.suffix());
        (self.new_visible, self.new_deleted)
    }
}

impl<D: TextDimension + Ord, F: FnMut(&FragmentSummary) -> bool> Iterator for Edits<'_, D, F> {
    type Item = (Edit<D>, Range<Anchor>);

    fn next(&mut self) -> Option<Self::Item> {
        let mut pending_edit: Option<Self::Item> = None;
        let cursor = self.fragments_cursor.as_mut()?;

        while let Some(fragment) = cursor.item() {
            if fragment.id < *self.range.start.0 {
                cursor.next();
                continue;
            } else if fragment.id > *self.range.end.0 {
                break;
            }

            if cursor.start().visible > self.visible_cursor.offset() {
                let summary = self.visible_cursor.summary(cursor.start().visible);
                self.old_end.add_assign(&summary);
                self.new_end.add_assign(&summary);
            }

            if pending_edit.as_ref().is_some_and(|(change, _)| change.new.end < self.new_end) {
                break;
            }

            let start_anchor = Anchor::new(fragment.timestamp, fragment.insertion_offset, Bias::Right, self.buffer_id);
            let end_anchor =
                Anchor::new(fragment.timestamp, fragment.insertion_offset + fragment.len, Bias::Left, self.buffer_id);

            if !fragment.was_visible(self.since, self.undos) && fragment.visible {
                let mut visible_end = cursor.end().visible;
                if fragment.id == *self.range.end.0 {
                    visible_end = cmp::min(
                        visible_end,
                        cursor.start().visible + (self.range.end.1 - fragment.insertion_offset) as usize,
                    );
                }

                let fragment_summary = self.visible_cursor.summary(visible_end);
                let mut new_end = self.new_end;
                new_end.add_assign(&fragment_summary);
                if let Some((edit, range)) = pending_edit.as_mut() {
                    edit.new.end = new_end;
                    range.end = end_anchor;
                } else {
                    pending_edit = Some((
                        Edit { old: self.old_end..self.old_end, new: self.new_end..new_end },
                        start_anchor..end_anchor,
                    ));
                }

                self.new_end = new_end;
            } else if fragment.was_visible(self.since, self.undos) && !fragment.visible {
                let mut deleted_end = cursor.end().deleted;
                if fragment.id == *self.range.end.0 {
                    deleted_end = cmp::min(
                        deleted_end,
                        cursor.start().deleted + (self.range.end.1 - fragment.insertion_offset) as usize,
                    );
                }

                if cursor.start().deleted > self.deleted_cursor.offset() {
                    self.deleted_cursor.seek_forward(cursor.start().deleted);
                }
                let fragment_summary = self.deleted_cursor.summary(deleted_end);
                let mut old_end = self.old_end;
                old_end.add_assign(&fragment_summary);
                if let Some((edit, range)) = pending_edit.as_mut() {
                    edit.old.end = old_end;
                    range.end = end_anchor;
                } else {
                    pending_edit = Some((
                        Edit { old: self.old_end..old_end, new: self.new_end..self.new_end },
                        start_anchor..end_anchor,
                    ));
                }

                self.old_end = old_end;
            }

            cursor.next();
        }

        pending_edit
    }
}

impl Fragment {
    fn is_visible(&self, undos: &UndoMap) -> bool {
        !undos.is_undone(self.timestamp) && self.deletions.iter().all(|d| undos.is_undone(*d))
    }

    fn was_visible(&self, version: &clock::Global, undos: &UndoMap) -> bool {
        (version.observed(self.timestamp) && !undos.was_undone(self.timestamp, version))
            && self.deletions.iter().all(|d| !version.observed(*d) || undos.was_undone(*d, version))
    }
}

impl sum_tree::Item for Fragment {
    type Summary = FragmentSummary;

    fn summary(&self, (): ()) -> Self::Summary {
        let mut max_version = clock::Global::new();
        max_version.observe(self.timestamp);
        for deletion in &self.deletions {
            max_version.observe(*deletion);
        }
        max_version.join(&self.max_undos);

        if self.visible {
            FragmentSummary {
                max_id: self.id.clone(),
                text: FragmentTextSummary { visible: self.len as usize, deleted: 0 },
                max_version,
            }
        } else {
            FragmentSummary {
                max_id: self.id.clone(),
                text: FragmentTextSummary { visible: 0, deleted: self.len as usize },
                max_version,
            }
        }
    }
}

impl sum_tree::ContextLessSummary for FragmentSummary {
    fn zero() -> Self {
        FragmentSummary::default()
    }

    fn add_summary(&mut self, other: &Self) {
        self.max_id.assign(&other.max_id);
        self.text.visible += &other.text.visible;
        self.text.deleted += &other.text.deleted;
        self.max_version.join(&other.max_version);
    }
}

impl Default for FragmentSummary {
    fn default() -> Self {
        FragmentSummary {
            max_id: Locator::min(),
            text: FragmentTextSummary::default(),
            max_version: clock::Global::new(),
        }
    }
}

impl sum_tree::Item for InsertionFragment {
    type Summary = InsertionFragmentKey;

    fn summary(&self, _cx: ()) -> Self::Summary {
        InsertionFragmentKey { timestamp: self.timestamp, split_offset: self.split_offset }
    }
}

impl sum_tree::KeyedItem for InsertionFragment {
    type Key = InsertionFragmentKey;

    fn key(&self) -> Self::Key {
        sum_tree::Item::summary(self, ())
    }
}

impl InsertionFragment {
    fn new(fragment: &Fragment) -> Self {
        Self {
            timestamp: fragment.timestamp,
            split_offset: fragment.insertion_offset,
            fragment_id: fragment.id.clone(),
        }
    }

    fn insert_new(fragment: &Fragment) -> sum_tree::Edit<Self> {
        sum_tree::Edit::Insert(Self::new(fragment))
    }
}

impl sum_tree::ContextLessSummary for InsertionFragmentKey {
    fn zero() -> Self {
        InsertionFragmentKey { timestamp: Lamport::MIN, split_offset: 0 }
    }

    fn add_summary(&mut self, summary: &Self) {
        *self = *summary;
    }
}

impl sum_tree::Dimension<'_, FragmentSummary> for usize {
    fn zero((): ()) -> Self {
        Default::default()
    }

    fn add_summary(&mut self, summary: &FragmentSummary, (): ()) {
        *self += summary.text.visible;
    }
}

impl<'a> sum_tree::Dimension<'a, FragmentSummary> for Option<&'a Locator> {
    fn zero((): ()) -> Self {
        Option::default()
    }

    fn add_summary(&mut self, summary: &'a FragmentSummary, (): ()) {
        *self = Some(&summary.max_id);
    }
}

impl sum_tree::SeekTarget<'_, FragmentSummary, FragmentTextSummary> for usize {
    fn cmp(&self, cursor_location: &FragmentTextSummary, (): ()) -> Ordering {
        Ord::cmp(self, &cursor_location.visible)
    }
}

pub trait ToOffset {
    fn to_offset(&self, snapshot: &BufferSnapshot) -> usize;
    /// Turns this point into the next offset in the buffer that comes after this, respecting utf8 boundaries.
    fn to_next_offset(&self, snapshot: &BufferSnapshot) -> usize {
        snapshot.visible_text.ceil_char_boundary(self.to_offset(snapshot) + 1)
    }
    /// Turns this point into the previous offset in the buffer that comes before this, respecting utf8 boundaries.
    fn to_previous_offset(&self, snapshot: &BufferSnapshot) -> usize {
        snapshot.visible_text.floor_char_boundary(self.to_offset(snapshot).saturating_sub(1))
    }
}

impl ToOffset for Point {
    #[inline]
    fn to_offset(&self, snapshot: &BufferSnapshot) -> usize {
        snapshot.point_to_offset(*self)
    }
}

impl ToOffset for usize {
    #[track_caller]
    fn to_offset(&self, snapshot: &BufferSnapshot) -> usize {
        if snapshot.as_rope().assert_char_boundary::<false>(*self) {
            *self
        } else {
            snapshot.as_rope().floor_char_boundary(*self)
        }
    }
}

impl ToOffset for Anchor {
    #[inline]
    fn to_offset(&self, snapshot: &BufferSnapshot) -> usize {
        snapshot.offset_for_anchor(self)
    }
}

impl<T: ToOffset> ToOffset for &T {
    #[inline]
    fn to_offset(&self, content: &BufferSnapshot) -> usize {
        (*self).to_offset(content)
    }
}

impl ToOffset for PointUtf16 {
    #[inline]
    fn to_offset(&self, snapshot: &BufferSnapshot) -> usize {
        snapshot.point_utf16_to_offset(*self)
    }
}

impl ToOffset for Unclipped<PointUtf16> {
    #[inline]
    fn to_offset(&self, snapshot: &BufferSnapshot) -> usize {
        snapshot.unclipped_point_utf16_to_offset(*self)
    }
}

pub trait ToPoint {
    fn to_point(&self, snapshot: &BufferSnapshot) -> Point;
}

impl ToPoint for Anchor {
    #[inline]
    fn to_point(&self, snapshot: &BufferSnapshot) -> Point {
        snapshot.summary_for_anchor(self)
    }
}

impl ToPoint for usize {
    #[inline]
    fn to_point(&self, snapshot: &BufferSnapshot) -> Point {
        snapshot.offset_to_point(*self)
    }
}

impl ToPoint for Point {
    #[inline]
    fn to_point(&self, _: &BufferSnapshot) -> Point {
        *self
    }
}

impl ToPoint for Unclipped<PointUtf16> {
    #[inline]
    fn to_point(&self, snapshot: &BufferSnapshot) -> Point {
        snapshot.unclipped_point_utf16_to_point(*self)
    }
}

pub trait ToPointUtf16 {
    fn to_point_utf16(&self, snapshot: &BufferSnapshot) -> PointUtf16;
}

impl ToPointUtf16 for Anchor {
    #[inline]
    fn to_point_utf16(&self, snapshot: &BufferSnapshot) -> PointUtf16 {
        snapshot.summary_for_anchor(self)
    }
}

impl ToPointUtf16 for usize {
    #[inline]
    fn to_point_utf16(&self, snapshot: &BufferSnapshot) -> PointUtf16 {
        snapshot.offset_to_point_utf16(*self)
    }
}

impl ToPointUtf16 for PointUtf16 {
    #[inline]
    fn to_point_utf16(&self, _: &BufferSnapshot) -> PointUtf16 {
        *self
    }
}

impl ToPointUtf16 for Point {
    #[inline]
    fn to_point_utf16(&self, snapshot: &BufferSnapshot) -> PointUtf16 {
        snapshot.point_to_point_utf16(*self)
    }
}

pub trait ToOffsetUtf16 {
    fn to_offset_utf16(&self, snapshot: &BufferSnapshot) -> OffsetUtf16;
}

impl ToOffsetUtf16 for Anchor {
    #[inline]
    fn to_offset_utf16(&self, snapshot: &BufferSnapshot) -> OffsetUtf16 {
        snapshot.summary_for_anchor(self)
    }
}

impl ToOffsetUtf16 for usize {
    #[inline]
    fn to_offset_utf16(&self, snapshot: &BufferSnapshot) -> OffsetUtf16 {
        snapshot.offset_to_offset_utf16(*self)
    }
}

impl ToOffsetUtf16 for OffsetUtf16 {
    #[inline]
    fn to_offset_utf16(&self, _snapshot: &BufferSnapshot) -> OffsetUtf16 {
        *self
    }
}

pub trait FromAnchor {
    fn from_anchor(anchor: &Anchor, snapshot: &BufferSnapshot) -> Self;
}

impl FromAnchor for Anchor {
    #[inline]
    fn from_anchor(anchor: &Anchor, _snapshot: &BufferSnapshot) -> Self {
        *anchor
    }
}

impl FromAnchor for Point {
    #[inline]
    fn from_anchor(anchor: &Anchor, snapshot: &BufferSnapshot) -> Self {
        snapshot.summary_for_anchor(anchor)
    }
}

impl FromAnchor for PointUtf16 {
    #[inline]
    fn from_anchor(anchor: &Anchor, snapshot: &BufferSnapshot) -> Self {
        snapshot.summary_for_anchor(anchor)
    }
}

impl FromAnchor for usize {
    #[inline]
    fn from_anchor(anchor: &Anchor, snapshot: &BufferSnapshot) -> Self {
        snapshot.offset_for_anchor(anchor)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LineEnding {
    #[default]
    Unix,
    Windows,
}

impl LineEnding {
    const fn as_str(self) -> &'static str {
        match self {
            LineEnding::Unix => "\n",
            LineEnding::Windows => "\r\n",
        }
    }

    pub const fn label(&self) -> &'static str {
        match self {
            LineEnding::Unix => "LF",
            LineEnding::Windows => "CRLF",
        }
    }

    pub fn detect(text: &str) -> Self {
        let mut max_ix = cmp::min(text.len(), 1000);
        while !text.is_char_boundary(max_ix) {
            max_ix -= 1;
        }

        if let Some(ix) = text[..max_ix].find(['\n']) {
            if ix > 0 && text.as_bytes()[ix - 1] == b'\r' { Self::Windows } else { Self::Unix }
        } else {
            Self::default()
        }
    }

    pub fn normalize(text: &mut String) {
        if let Cow::Owned(replaced) = LINE_SEPARATORS_REGEX.replace_all(text, "\n") {
            *text = replaced;
        }
    }

    pub fn normalize_arc(text: Arc<str>) -> Arc<str> {
        if let Cow::Owned(replaced) = LINE_SEPARATORS_REGEX.replace_all(&text, "\n") { replaced.into() } else { text }
    }

    /// Converts `text` to use this line ending.
    ///
    /// Detects the existing line ending of `text` first; if it already matches
    /// `self`, the string is returned unchanged. Mixed line endings are not
    /// supported: detection is based on the first newline found.
    pub fn apply(&self, text: String) -> String {
        match (LineEnding::detect(&text), self) {
            (LineEnding::Unix, LineEnding::Unix) | (LineEnding::Windows, LineEnding::Windows) => text,
            (LineEnding::Unix, LineEnding::Windows) => text.replace('\n', "\r\n"),
            (LineEnding::Windows, LineEnding::Unix) => {
                let mut result = text;
                LineEnding::normalize(&mut result);
                result
            }
        }
    }
}

pub fn chunks_with_line_ending(rope: &Rope, line_ending: LineEnding) -> impl Iterator<Item = &str> {
    rope.chunks().flat_map(move |chunk| {
        let mut newline = false;
        let end_with_newline = chunk.ends_with('\n').then_some(line_ending.as_str());
        chunk
            .lines()
            .flat_map(move |line| {
                let ending = newline.then(|| line_ending.as_str());
                newline = true;
                ending.into_iter().chain([line])
            })
            .chain(end_with_newline)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(text: &str) -> Buffer {
        let mut buffer = Buffer::new(BufferId::new(1).unwrap(), text);
        buffer.set_group_interval(Duration::ZERO);
        buffer
    }

    #[test]
    fn summary_for_min_max_and_inner_anchors() {
        let buffer = buffer("ab\ncdé\nf");
        let snapshot = buffer.snapshot();
        let id = snapshot.buffer_id;
        let end = snapshot.len();
        assert_eq!(snapshot.summary_for_anchor::<usize>(&Anchor::min_for_buffer(id)), 0);
        assert_eq!(snapshot.summary_for_anchor::<Point>(&Anchor::min_for_buffer(id)), Point::zero());
        assert_eq!(snapshot.summary_for_anchor::<usize>(&Anchor::max_for_buffer(id)), end);
        assert_eq!(snapshot.summary_for_anchor::<Point>(&Anchor::max_for_buffer(id)), Point::new(2, 1));
        assert_eq!(snapshot.summary_for_anchor::<Point>(&snapshot.anchor_before(4)), Point::new(1, 1));
        assert_eq!(snapshot.summary_for_anchor::<usize>(&snapshot.anchor_after(end)), end);
    }

    #[test]
    fn new_buffer_versions() {
        let empty = buffer("");
        assert_eq!(empty.version(), clock::Global::new());
        let full = buffer("a\r\nb");
        assert_eq!(full.text(), "a\nb");
        assert_eq!(full.line_ending(), LineEnding::Windows);
        assert!(full.version().changed_since(&empty.version()));
    }

    #[test]
    fn edit_ids_increase_and_are_observed() {
        let mut buffer = buffer("abc");
        let first = buffer.edit([(3..3, "d")]);
        let second = buffer.edit([(0..1, "")]);
        assert!(first < second);
        assert!(buffer.version().observed(first) && buffer.version().observed(second));
        assert_eq!(buffer.text(), "bcd");
    }

    #[test]
    fn edit_with_many_ranges_rebuilds_fragments() {
        let mut buffer = buffer(&"ab\n".repeat(2_000));
        buffer.edit((0..2_000).map(|row| (row * 3..row * 3 + 1, "xy")));
        assert_eq!(buffer.text(), "xyb\n".repeat(2_000));
        assert!(buffer.undo().is_some());
        assert_eq!(buffer.text(), "ab\n".repeat(2_000));
    }

    #[test]
    fn undo_and_redo() {
        let mut buffer = buffer("abc");
        buffer.edit([(3..3, "d")]);
        buffer.edit([(0..1, "")]);
        assert!(buffer.undo().is_some());
        assert_eq!(buffer.text(), "abcd");
        assert!(buffer.undo().is_some());
        assert_eq!(buffer.text(), "abc");
        assert!(buffer.undo().is_none());
        assert!(buffer.redo().is_some());
        assert_eq!(buffer.text(), "abcd");
        assert!(buffer.redo().is_some());
        assert_eq!(buffer.text(), "bcd");
        assert!(buffer.redo().is_none());
    }

    #[test]
    fn undo_and_redo_to_transaction() {
        let mut buffer = buffer("");
        let transaction = |buffer: &mut Buffer, offset: usize, text: &str| {
            let id = buffer.start_transaction().unwrap();
            buffer.edit([(offset..offset, text)]);
            buffer.end_transaction();
            id
        };
        transaction(&mut buffer, 0, "a");
        let second = transaction(&mut buffer, 1, "b");
        let third = transaction(&mut buffer, 2, "c");

        assert!(buffer.undo_to_transaction(second));
        assert_eq!(buffer.text(), "a");
        assert!(!buffer.undo_to_transaction(second));
        assert!(buffer.redo_to_transaction(second));
        assert_eq!(buffer.text(), "ab");
        assert!(buffer.redo_to_transaction(third));
        assert_eq!(buffer.text(), "abc");
        assert!(!buffer.redo_to_transaction(third));
    }

    #[test]
    fn undo_specific_transaction() {
        let mut buffer = buffer("");
        let first = buffer.start_transaction().unwrap();
        buffer.edit([(0..0, "a")]);
        buffer.end_transaction();
        buffer.edit([(1..1, "b")]);
        assert!(buffer.undo_transaction(first));
        assert_eq!(buffer.text(), "b");
        assert!(!buffer.undo_transaction(first));
    }

    #[test]
    fn edits_since_and_rope_for_version_follow_undo() {
        let mut buffer = buffer("abc");
        let base = buffer.version();
        buffer.edit([(1..2, "XY")]);
        let edited = buffer.version();
        assert_eq!(buffer.edits_since::<usize>(&base).collect::<Vec<_>>(), [Edit { old: 1..2, new: 1..3 }]);
        assert!(buffer.has_edits_since(&base));
        assert!(!buffer.has_edits_since(&edited));

        buffer.undo();
        assert_eq!(buffer.text(), "abc");
        assert_eq!(buffer.rope_for_version(&edited).to_string(), "aXYc");
        assert_eq!(buffer.rope_for_version(&base).to_string(), "abc");
        assert_eq!(buffer.edits_since::<usize>(&edited).collect::<Vec<_>>(), [Edit { old: 1..3, new: 1..2 }]);
        assert_eq!(buffer.edits_since::<usize>(&base).count(), 0);
    }

    #[test]
    fn anchors_survive_deletion_and_undo() {
        let mut buffer = buffer("hello world");
        let anchor = buffer.anchor_after(6);
        buffer.edit([(0..6, "")]);
        assert_eq!(anchor.to_offset(&buffer), 0);
        buffer.edit([(0..0, "big ")]);
        assert_eq!(anchor.to_offset(&buffer), 4);
        buffer.undo();
        buffer.undo();
        assert_eq!(buffer.text(), "hello world");
        assert_eq!(anchor.to_offset(&buffer), 6);
    }

    #[test]
    fn snapshot_with_edits_then_fast_forward() {
        let mut buffer = buffer("abc");
        let edited = buffer.snapshot_with_edits([(0..1, "z")]);
        assert!(edited.did_edit);
        assert_eq!(buffer.text(), "abc");
        assert_eq!(edited.snapshot.text(), "zbc");
        buffer.fast_forward(edited);
        assert_eq!(buffer.text(), "zbc");

        let later = buffer.edit([(3..3, "!")]);
        assert!(buffer.version().observed(later));
        assert_eq!(buffer.text(), "zbc!");

        let unchanged = buffer.snapshot_with_edits(Vec::<(Range<usize>, &str)>::new());
        assert!(!unchanged.did_edit);
    }
}
