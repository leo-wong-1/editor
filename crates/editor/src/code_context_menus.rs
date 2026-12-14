use std::cell::RefCell;
use std::cmp::Reverse;
use std::cmp::min;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::iter;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use actions::editor::CodeActionSource;
use actions::editor::ConfirmCodeAction;
use actions::editor::ConfirmCompletion;
use fuzzy::Case;
use fuzzy::LengthPenalty;
use fuzzy::StringMatch;
use fuzzy::StringMatchCandidate;
use gpui::AnyElement;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Div;
use gpui::Entity;
use gpui::FluentBuilder as _;
use gpui::Focusable as _;
use gpui::FontWeight;
use gpui::HighlightStyle;
use gpui::InteractiveElement as _;
use gpui::IntoElement as _;
use gpui::ListSizingBehavior;
use gpui::ParentElement as _;
use gpui::Pixels;
use gpui::ScrollHandle;
use gpui::ScrollStrategy;
use gpui::SharedString;
use gpui::Size;
use gpui::StatefulInteractiveElement as _;
use gpui::StrikethroughStyle;
use gpui::Styled;
use gpui::StyledText;
use gpui::Task;
use gpui::UniformListScrollHandle;
use gpui::Window;
use gpui::div;
use gpui::px;
use gpui::rems;
use gpui::uniform_list;
use language::Buffer;
use language::CodeLabel;
use language::LanguageName;
use language::LanguageRegistry;
use lsp_types::CompletionItemKind;
use lsp_types::CompletionItemTag;
use markdown::Markdown;
use markdown::MarkdownElement;
use multi_buffer::Anchor;
use ordered_float::OrderedFloat;
use project::CodeAction;
use project::Completion;
use project::CompletionDisplayOptions;
use project::CompletionGroup;
use project::CompletionSource;
use project::lsp_store::CompletionDocumentation;
use rustc_hash::FxHashSet;
use task::SpawnInTerminal;
use ui::Color;
use ui::Divider;
use ui::IconSize;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::ListItem;
use ui::ListSubHeader;
use ui::Popover;
use ui::Toggleable as _;
use ui::Tooltip;
use ui::h_flex;
use ui::rems_from_px;

use crate::CodeActionProvider;
use crate::CompletionId;
use crate::CompletionProvider;
use crate::DisplayRow;
use crate::Editor;
use crate::EditorStyle;
use crate::ResolvedTasks;
use crate::hover_popover::hover_markdown_style;
use crate::hover_popover::open_markdown_url;
// lint: expect(module_cycle)
use crate::split_words;
use crate::styled_runs_for_code_label;

const MENU_ASIDE_X_PADDING: Pixels = px(16.);
const COMPLETION_MENU_MIN_WIDTH: Pixels = px(280.);
const COMPLETION_MENU_MAX_WIDTH: Pixels = px(540.);
const CODE_ACTION_MENU_MIN_WIDTH: Pixels = px(220.);
const CODE_ACTION_MENU_MAX_WIDTH: Pixels = px(540.);

// Markdown cache reduces flicker from unparsed docs; 16 is ~3x the items fetched around the selection,
// so revisited entries are usually ready.
const MARKDOWN_CACHE_MAX_SIZE: usize = 16;
const MARKDOWN_CACHE_BEFORE_ITEMS: usize = 2;
const MARKDOWN_CACHE_AFTER_ITEMS: usize = 2;

// Number of items beyond the visible items to resolve documentation.
const RESOLVE_BEFORE_ITEMS: usize = 4;
const RESOLVE_AFTER_ITEMS: usize = 4;

#[derive(Clone, Debug)]
pub(crate) enum CompletionMenuEntry {
    Match(StringMatch),
    Divider,
    GroupHeader(SharedString),
}

impl CompletionMenuEntry {
    pub(crate) const fn as_match(&self) -> Option<&StringMatch> {
        match self {
            CompletionMenuEntry::Match(m) => Some(m),
            CompletionMenuEntry::Divider | CompletionMenuEntry::GroupHeader(_) => None,
        }
    }

    const fn is_selectable(&self) -> bool {
        matches!(self, CompletionMenuEntry::Match(_))
    }
}

pub(crate) enum CodeContextMenu {
    Completions(CompletionsMenu),
    CodeActions(CodeActionsMenu),
}

impl CodeContextMenu {
    pub(crate) fn select_first(&mut self, provider: Option<&dyn CompletionProvider>, cx: &mut Context<Editor>) -> bool {
        if self.visible() {
            match self {
                CodeContextMenu::Completions(menu) => menu.select_first(provider, cx),
                CodeContextMenu::CodeActions(menu) => menu.select_first(cx),
            }
            true
        } else {
            false
        }
    }

    pub(crate) fn select_prev(&mut self, provider: Option<&dyn CompletionProvider>, cx: &mut Context<Editor>) -> bool {
        if self.visible() {
            match self {
                CodeContextMenu::Completions(menu) => menu.select_prev(provider, cx),
                CodeContextMenu::CodeActions(menu) => menu.select_prev(cx),
            }
            true
        } else {
            false
        }
    }

    pub(crate) fn select_next(&mut self, provider: Option<&dyn CompletionProvider>, cx: &mut Context<Editor>) -> bool {
        if self.visible() {
            match self {
                CodeContextMenu::Completions(menu) => menu.select_next(provider, cx),
                CodeContextMenu::CodeActions(menu) => menu.select_next(cx),
            }
            true
        } else {
            false
        }
    }

    pub(crate) fn select_last(&mut self, provider: Option<&dyn CompletionProvider>, cx: &mut Context<Editor>) -> bool {
        if self.visible() {
            match self {
                CodeContextMenu::Completions(menu) => menu.select_last(provider, cx),
                CodeContextMenu::CodeActions(menu) => menu.select_last(cx),
            }
            true
        } else {
            false
        }
    }

    pub(crate) fn visible(&self) -> bool {
        match self {
            CodeContextMenu::Completions(menu) => menu.visible(),
            CodeContextMenu::CodeActions(menu) => menu.visible(),
        }
    }

    pub(crate) const fn origin(&self) -> ContextMenuOrigin {
        match self {
            CodeContextMenu::Completions(menu) => menu.origin(),
            CodeContextMenu::CodeActions(menu) => menu.origin(),
        }
    }

    pub(crate) fn render(
        &self,
        style: &EditorStyle,
        max_height_in_lines: u32,
        window: &Window,
        cx: &Context<Editor>,
    ) -> AnyElement {
        match self {
            CodeContextMenu::Completions(menu) => menu.render(style, max_height_in_lines, window, cx),
            CodeContextMenu::CodeActions(menu) => menu.render(style, max_height_in_lines, window, cx),
        }
    }

    pub(crate) fn render_aside(
        &mut self,
        max_size: Size<Pixels>,
        window: &Window,
        cx: &mut Context<Editor>,
    ) -> Option<AnyElement> {
        match self {
            CodeContextMenu::Completions(menu) => menu.render_aside(max_size, window, cx),
            CodeContextMenu::CodeActions(menu) => menu.render_aside(max_size, window, cx),
        }
    }

    pub(crate) fn focused(&self, window: &Window, cx: &mut Context<Editor>) -> bool {
        match self {
            CodeContextMenu::Completions(completions_menu) => completions_menu
                .get_or_create_entry_markdown(completions_menu.selected_item, cx)
                .as_ref()
                .is_some_and(|markdown| markdown.focus_handle(cx).contains_focused(window, cx)),
            CodeContextMenu::CodeActions(_) => false,
        }
    }

    pub(crate) fn primary_scroll_handle(&self) -> UniformListScrollHandle {
        match self {
            CodeContextMenu::Completions(menu) => menu.scroll_handle.clone(),
            CodeContextMenu::CodeActions(menu) => menu.scroll_handle.clone(),
        }
    }
}

pub(crate) enum ContextMenuOrigin {
    Cursor,
    GutterIndicator(DisplayRow),
}

pub(crate) struct CompletionsMenu {
    pub(crate) id: CompletionId,
    pub(crate) source: CompletionsMenuSource,
    sort_completions: bool,
    pub(crate) initial_position: Anchor,
    pub(crate) initial_query: Option<Arc<str>>,
    pub(crate) is_incomplete: bool,
    pub(crate) buffer: Entity<Buffer>,
    pub(crate) completions: Rc<RefCell<Box<[Completion]>>>,
    /// String match candidate for each completion, grouped by `match_start`.
    match_candidates: Arc<[(Option<text::Anchor>, Vec<StringMatchCandidate>)]>,
    label_match_state: LabelMatchState,
    /// Entries displayed in the menu, which is a filtered and sorted subset of `match_candidates`.
    pub(crate) entries: Rc<RefCell<Box<[CompletionMenuEntry]>>>,
    pub(crate) selected_item: usize,
    filter_task: Task<()>,
    cancel_filter: Arc<AtomicBool>,
    scroll_handle: UniformListScrollHandle,
    // The `ScrollHandle` used on the Markdown documentation rendered on the
    // side of the completions menu.
    scroll_handle_aside: ScrollHandle,
    resolve_completions: bool,
    show_completion_documentation: bool,
    last_rendered_range: Rc<RefCell<Option<Range<usize>>>>,
    #[allow(clippy::type_complexity)]
    markdown_cache: Rc<RefCell<VecDeque<(MarkdownCacheKey, Entity<Markdown>)>>>,
    language_registry: Option<Arc<LanguageRegistry>>,
    language: Option<LanguageName>,
    display_options: CompletionDisplayOptions,
}

#[derive(Clone, Debug, PartialEq)]
enum MarkdownCacheKey {
    ForCandidate { candidate_id: usize },
    ForCompletionMatch { new_text: String, markdown_source: SharedString },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum CompletionsMenuSource {
    /// Show all completions (words, snippets, LSP).
    Normal,
    /// Show only snippets; used after typing a non-word character.
    SnippetsOnly,
    /// Tab stops within a snippet that have a predefined finite set of choices.
    SnippetChoices,
    /// Show only words; used when word completions are explicitly triggered.
    Words { ignore_threshold: bool },
}

pub(crate) struct CompletionMatchResults {
    /// Fuzzy match result against the filter text.
    filter_matches: Vec<StringMatch>,
    /// Fuzzy match result against the displayed label.
    label_matches: Box<[Option<StringMatch>]>,
}

/// The state for a second fuzzy match against the displayed label, used to
/// render match highlights when the filter text differs from the label.
struct LabelMatchState {
    /// Candidates for the label match.
    candidates: Arc<[StringMatchCandidate]>,
    /// Results of the label match.
    label_matches: Rc<RefCell<Box<[Option<StringMatch>]>>>,
}

impl LabelMatchState {
    fn new(completions: &[Completion]) -> Self {
        let candidates = completions
            .iter()
            .enumerate()
            .map(|(id, completion)| StringMatchCandidate::new(id, completion.label.filter_text()))
            .collect();
        let matches = iter::repeat_n(None, completions.len()).collect();
        Self { candidates, label_matches: Rc::new(RefCell::new(matches)) }
    }
}

// TODO: There should really be a wrapper around fuzzy match tasks that does this.
impl Drop for CompletionsMenu {
    fn drop(&mut self) {
        self.cancel_filter.store(true, Ordering::Relaxed);
    }
}

impl CompletionsMenu {
    pub(crate) fn new(
        id: CompletionId,
        source: CompletionsMenuSource,
        sort_completions: bool,
        show_completion_documentation: bool,
        initial_position: Anchor,
        initial_query: Option<Arc<str>>,
        is_incomplete: bool,
        buffer: Entity<Buffer>,
        completions: Box<[Completion]>,
        scroll_handle: Option<UniformListScrollHandle>,
        display_options: CompletionDisplayOptions,
        language_registry: Option<Arc<LanguageRegistry>>,
        language: Option<LanguageName>,
        cx: &mut Context<Editor>,
    ) -> Self {
        let match_candidates = completions
            .iter()
            .enumerate()
            .map(|(id, completion)| StringMatchCandidate::new(id, completion.filter_text()))
            .fold(HashMap::<_, Vec<_>>::new(), |mut groups, candidate| {
                groups.entry(completions[candidate.id].match_start).or_default().push(candidate);
                groups
            })
            .into_iter()
            .collect();
        let label_match_state = LabelMatchState::new(&completions);

        let completions_menu = Self {
            id,
            source,
            sort_completions,
            initial_position,
            initial_query,
            is_incomplete,
            buffer,
            show_completion_documentation,
            completions: RefCell::new(completions).into(),
            match_candidates,
            label_match_state,
            entries: Rc::new(RefCell::new(Box::new([]))),
            selected_item: 0,
            filter_task: Task::ready(()),
            cancel_filter: Arc::new(AtomicBool::new(false)),
            scroll_handle: scroll_handle.unwrap_or_default(),
            scroll_handle_aside: ScrollHandle::new(),
            resolve_completions: true,
            last_rendered_range: RefCell::new(None).into(),
            markdown_cache: RefCell::new(VecDeque::new()).into(),
            language_registry,
            language,
            display_options,
        };

        completions_menu.start_markdown_parse_for_nearby_entries(cx);

        completions_menu
    }

    pub(crate) fn new_snippet_choices(
        id: CompletionId,
        sort_completions: bool,
        choices: &[String],
        initial_position: Anchor,
        selection: Range<text::Anchor>,
        buffer: Entity<Buffer>,
        scroll_handle: Option<UniformListScrollHandle>,
    ) -> Self {
        let completions: Box<[Completion]> = choices
            .iter()
            .map(|choice| Completion {
                replace_range: selection.clone(),
                new_text: choice.clone(),
                label: CodeLabel::plain(choice.clone(), None),
                match_start: None,
                snippet_deduplication_key: None,
                documentation: None,
                confirm: None,
                insert_text_mode: None,
                source: CompletionSource::Custom,
                group: None,
            })
            .collect();

        let match_candidates = Arc::new([(
            None,
            choices.iter().enumerate().map(|(id, completion)| StringMatchCandidate::new(id, completion)).collect(),
        )]);
        let label_match_state = LabelMatchState::new(&completions);
        let entries = choices
            .iter()
            .enumerate()
            .map(|(id, completion)| {
                CompletionMenuEntry::Match(StringMatch {
                    candidate_id: id,
                    score: 1.,
                    positions: vec![],
                    string: completion.into(),
                })
            })
            .collect();
        Self {
            id,
            source: CompletionsMenuSource::SnippetChoices,
            sort_completions,
            initial_position,
            initial_query: None,
            is_incomplete: false,
            buffer,
            completions: RefCell::new(completions).into(),
            match_candidates,
            label_match_state,
            entries: RefCell::new(entries).into(),
            selected_item: 0,
            filter_task: Task::ready(()),
            cancel_filter: Arc::new(AtomicBool::new(false)),
            scroll_handle: scroll_handle.unwrap_or_default(),
            scroll_handle_aside: ScrollHandle::new(),
            resolve_completions: false,
            show_completion_documentation: false,
            last_rendered_range: RefCell::new(None).into(),
            markdown_cache: RefCell::new(VecDeque::new()).into(),
            language_registry: None,
            language: None,
            display_options: CompletionDisplayOptions::default(),
        }
    }

    fn select_first(&mut self, provider: Option<&dyn CompletionProvider>, cx: &mut Context<Editor>) {
        let entries = self.entries.borrow();
        if entries.is_empty() {
            return;
        }
        let start = if self.scroll_handle.y_flipped() { entries.len() - 1 } else { 0 };
        drop(entries);
        let index = self.find_selectable_entry(start, !self.scroll_handle.y_flipped());
        if let Some(index) = index {
            self.update_selection_index(index, provider, cx);
        }
    }

    fn select_last(&mut self, provider: Option<&dyn CompletionProvider>, cx: &mut Context<Editor>) {
        let entries = self.entries.borrow();
        if entries.is_empty() {
            return;
        }
        let start = if self.scroll_handle.y_flipped() { 0 } else { entries.len() - 1 };
        drop(entries);
        let index = self.find_selectable_entry(start, self.scroll_handle.y_flipped());
        if let Some(index) = index {
            self.update_selection_index(index, provider, cx);
        }
    }

    fn select_prev(&mut self, provider: Option<&dyn CompletionProvider>, cx: &mut Context<Editor>) {
        let index = if self.scroll_handle.y_flipped() { self.next_match_index() } else { self.prev_match_index() };
        self.update_selection_index(index, provider, cx);
    }

    fn select_next(&mut self, provider: Option<&dyn CompletionProvider>, cx: &mut Context<Editor>) {
        let index = if self.scroll_handle.y_flipped() { self.prev_match_index() } else { self.next_match_index() };
        self.update_selection_index(index, provider, cx);
    }

    fn update_selection_index(
        &mut self,
        match_index: usize,
        provider: Option<&dyn CompletionProvider>,
        cx: &mut Context<Editor>,
    ) {
        if self.selected_item != match_index {
            self.selected_item = match_index;
            self.handle_selection_changed(provider, cx);
        }
    }

    fn prev_match_index(&self) -> usize {
        let entries = self.entries.borrow();
        let len = entries.len();
        if len == 0 {
            return 0;
        }
        let mut index = if self.selected_item > 0 { self.selected_item - 1 } else { len - 1 };
        let start = index;
        loop {
            if entries[index].is_selectable() {
                return index;
            }
            index = if index > 0 { index - 1 } else { len - 1 };
            if index == start {
                return self.selected_item;
            }
        }
    }

    fn next_match_index(&self) -> usize {
        let entries = self.entries.borrow();
        let len = entries.len();
        if len == 0 {
            return 0;
        }
        let mut index = if self.selected_item + 1 < len { self.selected_item + 1 } else { 0 };
        let start = index;
        loop {
            if entries[index].is_selectable() {
                return index;
            }
            index = if index + 1 < len { index + 1 } else { 0 };
            if index == start {
                return self.selected_item;
            }
        }
    }

    fn find_selectable_entry(&self, start: usize, forward: bool) -> Option<usize> {
        let entries = self.entries.borrow();
        let len = entries.len();
        if len == 0 {
            return None;
        }
        let mut index = start;
        loop {
            if entries[index].is_selectable() {
                return Some(index);
            }
            if forward {
                index = if index + 1 < len { index + 1 } else { 0 };
            } else {
                index = if index > 0 { index - 1 } else { len - 1 };
            }
            if index == start {
                return None;
            }
        }
    }

    fn handle_selection_changed(&mut self, provider: Option<&dyn CompletionProvider>, cx: &mut Context<Editor>) {
        self.scroll_handle.scroll_to_item(self.selected_item, ScrollStrategy::Nearest);
        self.resolve_visible_completions(provider, cx);
        self.start_markdown_parse_for_nearby_entries(cx);
        cx.notify();
    }

    fn resolve_visible_completions(&mut self, provider: Option<&dyn CompletionProvider>, cx: &mut Context<Editor>) {
        const APPROXIMATE_VISIBLE_COUNT: usize = 12;

        if !self.resolve_completions {
            return;
        }
        let Some(provider) = provider else {
            return;
        };

        let entries = self.entries.borrow();
        if entries.is_empty() {
            return;
        }
        if self.selected_item >= entries.len() {
            log::error!("bug: completion selected_item >= entries.len(): {} >= {}", self.selected_item, entries.len());
            self.selected_item = entries.len() - 1;
        }

        // Resolve every displayed item since single-line docs may render inline. `last_rendered_range` may not
        // overlap at the very start or end, so use a range based on the last rendered count.
        let last_rendered_range = self.last_rendered_range.borrow().clone();
        let visible_count = last_rendered_range.clone().map_or(APPROXIMATE_VISIBLE_COUNT, Iterator::count);
        let entry_range = if self.selected_item == 0 {
            0..min(visible_count, entries.len())
        } else if self.selected_item == entries.len() - 1 {
            entries.len().saturating_sub(visible_count)..entries.len()
        } else {
            last_rendered_range.map_or(0..0, |range| min(range.start, entries.len())..min(range.end, entries.len()))
        };

        // Expand the range to resolve more completions than are predicted to be visible, to reduce
        // jank on navigation.
        let entry_indices =
            expanded_and_wrapped_usize_range(entry_range, RESOLVE_BEFORE_ITEMS, RESOLVE_AFTER_ITEMS, entries.len());

        // Avoid work by sometimes filtering out completions that already have documentation.
        // This filtering doesn't happen if the completions are currently being updated.
        let completions = self.completions.borrow();
        let candidate_ids = entry_indices
            .filter_map(|i| entries[i].as_match().map(|m| m.candidate_id))
            .filter(|i| completions[*i].documentation.is_none());

        // Current selection is always resolved even if it already has documentation, to handle
        // out-of-spec language servers that return more results later.
        let Some(selected_candidate_id) = entries[self.selected_item].as_match().map(|m| m.candidate_id) else {
            drop(entries);
            drop(completions);
            return;
        };
        let candidate_ids = iter::once(selected_candidate_id)
            .chain(candidate_ids.filter(|id| *id != selected_candidate_id))
            .collect::<Vec<usize>>();
        drop(entries);

        if candidate_ids.is_empty() {
            return;
        }

        let resolve_task =
            provider.resolve_completions(self.buffer.clone(), candidate_ids, Rc::clone(&self.completions), cx);

        let completion_id = self.id;
        cx.spawn(async move |editor, cx| {
            let resolved = match resolve_task.await {
                Ok(resolved) => resolved,
                Err(error) => {
                    log::error!("{error:#}");
                    false
                }
            };
            if resolved {
                editor
                    .update(cx, |editor, cx| {
                        // `resolve_completions` modified state affecting display.
                        cx.notify();
                        // lint: expect(module_cycle)
                        editor.with_completions_menu_matching_id(completion_id, |menu| {
                            if let Some(menu) = menu {
                                menu.start_markdown_parse_for_nearby_entries(cx);
                            }
                        });
                    })
                    .ok();
            }
        })
        .detach();
    }

    fn start_markdown_parse_for_nearby_entries(&self, cx: &mut Context<Editor>) {
        // Nearer items are enqueued first, so they end up further back in the cache; acceptable since
        // `get_or_create_markdown` moves the selection to the front.
        let entry_indices = wrapped_usize_outward_from(
            self.selected_item,
            MARKDOWN_CACHE_BEFORE_ITEMS,
            MARKDOWN_CACHE_AFTER_ITEMS,
            self.entries.borrow().len(),
        );

        for index in entry_indices {
            self.get_or_create_entry_markdown(index, cx);
        }
    }

    fn get_or_create_entry_markdown(&self, index: usize, cx: &mut Context<Editor>) -> Option<Entity<Markdown>> {
        let entries = self.entries.borrow();
        if index >= entries.len() {
            return None;
        }
        let candidate_id = entries[index].as_match()?.candidate_id;
        let completions = self.completions.borrow();
        match &completions[candidate_id].documentation {
            Some(CompletionDocumentation::MultiLineMarkdown(source)) if !source.is_empty() => self
                .get_or_create_markdown(candidate_id, Some(source), false, &completions, cx)
                .map(|(_, markdown)| markdown),
            _ => None,
        }
    }

    fn get_or_create_markdown(
        &self,
        candidate_id: usize,
        source: Option<&SharedString>,
        is_render: bool,
        completions: &[Completion],
        cx: &mut Context<Editor>,
    ) -> Option<(bool, Entity<Markdown>)> {
        let mut markdown_cache = self.markdown_cache.borrow_mut();

        let mut has_completion_match_cache_entry = false;
        let mut matching_entry = markdown_cache.iter().enumerate().find(|(_, (key, _))| match key {
            MarkdownCacheKey::ForCandidate { candidate_id: id } => *id == candidate_id,
            MarkdownCacheKey::ForCompletionMatch { .. } => {
                has_completion_match_cache_entry = true;
                false
            }
        });

        if has_completion_match_cache_entry && matching_entry.is_none() {
            if let Some(source) = source {
                matching_entry = markdown_cache.iter().enumerate().find(|(_, (key, _))| {
                    matches!(key, MarkdownCacheKey::ForCompletionMatch { markdown_source, .. }
                                if markdown_source == source)
                });
            } else {
                // Reuse docs when new_text matches to reduce flicker while typing; resolution corrects any wrong guess.
                let completion = &completions[candidate_id];
                matching_entry = markdown_cache.iter().enumerate().find(|(_, (key, _))| {
                    matches!(key, MarkdownCacheKey::ForCompletionMatch { new_text, .. }
                                if new_text == &completion.new_text)
                });
            }
        }

        if let Some((cache_index, (key, markdown))) = matching_entry {
            let markdown = markdown.clone();

            // Since the markdown source matches, the key can now be ForCandidate.
            if source.is_some() && matches!(key, MarkdownCacheKey::ForCompletionMatch { .. }) {
                markdown_cache[cache_index].0 = MarkdownCacheKey::ForCandidate { candidate_id };
            }

            if is_render && cache_index != 0 {
                // Move the current selection's cache entry to the front.
                markdown_cache.rotate_right(1);
                let cache_len = markdown_cache.len();
                markdown_cache.swap(0, (cache_index + 1) % cache_len);
            }

            let is_parsing = markdown.update(cx, |markdown, cx| {
                if let Some(source) = source {
                    // `reset` is called as it's possible for documentation to change due to resolve
                    // requests. It does nothing if `source` is unchanged.
                    markdown.reset(source.clone(), cx);
                }
                markdown.is_parsing()
            });
            return Some((is_parsing, markdown));
        }

        let Some(source) = source else {
            // Can't create markdown as there is no source.
            return None;
        };

        if markdown_cache.len() < MARKDOWN_CACHE_MAX_SIZE {
            let markdown =
                cx.new(|cx| Markdown::new(source.clone(), self.language_registry.clone(), self.language.clone(), cx));
            // Handles redraw when the markdown is done parsing. The current render is for a
            // deferred draw, and so without this did not redraw when `markdown` notified.
            cx.observe(&markdown, |_, _, cx| cx.notify()).detach();
            markdown_cache.push_front((MarkdownCacheKey::ForCandidate { candidate_id }, markdown.clone()));
            Some((true, markdown))
        } else {
            // Moves the last cache entry to the start. The ring buffer is full, so this does no
            // copying and just shifts indexes.
            markdown_cache.rotate_right(1);
            markdown_cache[0].0 = MarkdownCacheKey::ForCandidate { candidate_id };
            let markdown = &markdown_cache[0].1;
            markdown.update(cx, |markdown, cx| markdown.reset(source.clone(), cx));
            Some((true, markdown.clone()))
        }
    }

    pub(crate) fn visible(&self) -> bool {
        self.entries.borrow().iter().any(|e| e.as_match().is_some())
    }

    const fn origin(&self) -> ContextMenuOrigin {
        ContextMenuOrigin::Cursor
    }

    fn render(
        &self,
        style: &EditorStyle,
        max_height_in_lines: u32,
        window: &Window,
        cx: &Context<Editor>,
    ) -> AnyElement {
        let show_completion_documentation = self.show_completion_documentation;
        let widest_completion_ix = if self.display_options.dynamic_width {
            let completions = self.completions.borrow();
            let widest_completion_ix = self
                .entries
                .borrow()
                .iter()
                .enumerate()
                .filter_map(|(ix, entry)| entry.as_match().map(|m| (ix, m)))
                .max_by_key(|(_, mat)| {
                    let completion = &completions[mat.candidate_id];
                    let documentation = &completion.documentation;

                    let mut len = completion.label.text.chars().count();
                    if show_completion_documentation {
                        match documentation {
                            Some(CompletionDocumentation::SingleLine(text)) => {
                                len += text.chars().count();
                            }
                            Some(CompletionDocumentation::SingleLineAndMultiLinePlainText { single_line, .. }) => {
                                len += single_line.chars().count();
                            }
                            _ => {}
                        }
                    }

                    len
                })
                .map(|(ix, _)| ix);
            drop(completions);
            widest_completion_ix
        } else {
            None
        };

        let selected_item = self.selected_item;
        let completions = Rc::clone(&self.completions);
        let entries = Rc::clone(&self.entries);
        let label_matches = Rc::clone(&self.label_match_state.label_matches);
        let last_rendered_range = Rc::clone(&self.last_rendered_range);
        let style = style.clone();
        let list = uniform_list(
            "completions",
            self.entries.borrow().len(),
            cx.processor(move |_editor, range: Range<usize>, _window, cx| {
                last_rendered_range.borrow_mut().replace(range.clone());
                let start_ix = range.start;
                let completions_guard = completions.borrow_mut();
                let label_matches_guard = label_matches.borrow();

                entries.borrow()[range]
                    .iter()
                    .enumerate()
                    .map(|(ix, entry)| {
                        let item_ix = start_ix + ix;

                        let Some(mat) = entry.as_match() else {
                            return match entry {
                                CompletionMenuEntry::GroupHeader(label) => {
                                    div().child(ListSubHeader::new(label.clone()).inset(true)).into_any_element()
                                }
                                CompletionMenuEntry::Divider => {
                                    h_flex().flex_1().size_full().child(Divider::horizontal()).into_any_element()
                                }
                                CompletionMenuEntry::Match(_) => unreachable!(),
                            };
                        };

                        let completion = &completions_guard[mat.candidate_id];
                        let documentation =
                            if show_completion_documentation { &completion.documentation } else { &None };

                        let filter_start = completion.label.filter_range.start;

                        let match_highlights = label_matches_guard
                            .get(mat.candidate_id)
                            .and_then(Option::as_ref)
                            .filter(|label_match| {
                                // in case label changes during completion/resolve
                                label_match.string == completion.label.filter_text()
                            })
                            .or_else(|| {
                                // Some servers change labels during resolve; `mat` offsets index the candidate text,
                                // so reuse them only if it equals the displayed label's filter slice.
                                (mat.string == completion.label.filter_text()).then_some(mat)
                            })
                            .into_iter()
                            .flat_map(|string_match| {
                                string_match.ranges().map(|range| {
                                    (filter_start + range.start..filter_start + range.end, FontWeight::BOLD.into())
                                })
                            });

                        let highlights = gpui::combine_highlights(
                            match_highlights,
                            styled_runs_for_code_label(&completion.label, style.syntax, &style.cursor_colors).map(
                                |(range, mut highlight)| {
                                    // Ignore font weight for syntax highlighting, as we'll use it
                                    // for fuzzy matches.
                                    highlight.font_weight = None;
                                    if completion
                                        .source
                                        .lsp_completion(false)
                                        .and_then(|lsp_completion| {
                                            match (lsp_completion.deprecated, &lsp_completion.tags) {
                                                (Some(true), _) => Some(true),
                                                (_, Some(tags)) => Some(tags.contains(&CompletionItemTag::DEPRECATED)),
                                                _ => None,
                                            }
                                        })
                                        .unwrap_or(false)
                                    {
                                        highlight.strikethrough =
                                            Some(StrikethroughStyle { thickness: 1.0.into(), ..Default::default() });
                                        highlight.color = Some(theme::theme().colors().text_muted);
                                    }

                                    (range, highlight)
                                },
                            ),
                        );

                        let highlights: Vec<_> = highlights.collect();

                        let ((main_text, main_highlights), (suffix_text, suffix_highlights)) =
                            split_completion_label(&completion.label.text, &completion.label.filter_range, &highlights);
                        let main_label =
                            StyledText::new(main_text.to_owned()).with_default_highlights(&style.text, main_highlights);

                        let suffix_label = if suffix_text.is_empty() {
                            None
                        } else {
                            let suffix_text_style =
                                gpui::TextStyle { color: theme::theme().colors().text_muted, ..style.text.clone() };
                            Some(
                                StyledText::new(suffix_text.to_owned())
                                    .with_default_highlights(&suffix_text_style, suffix_highlights),
                            )
                        };

                        let documentation_label = match documentation {
                            Some(
                                CompletionDocumentation::SingleLine(text)
                                | CompletionDocumentation::SingleLineAndMultiLinePlainText { single_line: text, .. },
                            ) => {
                                if text.trim().is_empty() {
                                    None
                                } else {
                                    Some(
                                        Label::new(text.trim().to_owned())
                                            .ml_4()
                                            .size(LabelSize::Small)
                                            .color(Color::Muted),
                                    )
                                }
                            }
                            _ => None,
                        };

                        let icon_or_color_slot = completion
                            .color()
                            .map(|color| div().flex_shrink_0().size_3p5().rounded_xs().bg(color).into_any_element());

                        let kind_letter = render_completion_kind_letter(completion.kind(), item_ix, &style);
                        let start_slot = match icon_or_color_slot {
                            Some(icon_or_color) => {
                                h_flex().gap_0p5().child(kind_letter).child(icon_or_color).into_any_element()
                            }
                            None => kind_letter,
                        };

                        div()
                            .min_w(COMPLETION_MENU_MIN_WIDTH)
                            .max_w(COMPLETION_MENU_MAX_WIDTH)
                            .child(
                                ListItem::new(mat.candidate_id)
                                    .inset(true)
                                    .toggle_state(item_ix == selected_item)
                                    .on_click(cx.listener(move |editor, _event, window, cx| {
                                        cx.stop_propagation();
                                        // lint: expect(module_cycle)
                                        if let Some(task) = editor.confirm_completion(
                                            &ConfirmCompletion { item_ix: Some(item_ix) },
                                            window,
                                            cx,
                                        ) {
                                            cx.spawn(async move |_, _| {
                                                if let Err(error) = task.await {
                                                    log::error!("{error:#}");
                                                }
                                            })
                                            .detach();
                                        }
                                    }))
                                    .start_slot::<AnyElement>(start_slot)
                                    .child(
                                        h_flex()
                                            .flex_grow_1()
                                            .justify_start()
                                            .child(div().flex_none().whitespace_nowrap().child(main_label))
                                            .when_some(suffix_label, |this, suffix| {
                                                this.child(div().truncate().child(suffix))
                                            }),
                                    )
                                    .when_some(documentation_label, |this, doc| {
                                        this.child(div().flex_shrink(1.0).ml_auto().min_w_0().child(doc.truncate()))
                                    }),
                            )
                            .into_any_element()
                    })
                    .collect()
            }),
        )
        .occlude()
        .max_h(max_height_in_lines as f32 * window.line_height())
        .track_scroll(&self.scroll_handle)
        .with_sizing_behavior(ListSizingBehavior::Infer)
        .map(|this| {
            if self.display_options.dynamic_width {
                this.with_width_from_item(widest_completion_ix)
            } else {
                this.w(rems(34.))
            }
        });

        Popover::new().child(div().child(list)).into_any_element()
    }

    fn render_aside(&self, max_size: Size<Pixels>, window: &Window, cx: &mut Context<Editor>) -> Option<AnyElement> {
        if !self.show_completion_documentation {
            return None;
        }

        let entries = self.entries.borrow();
        let mat = entries[self.selected_item].as_match()?;
        let completions = self.completions.borrow();
        let multiline_docs = match completions[mat.candidate_id].documentation.as_ref() {
            Some(CompletionDocumentation::MultiLinePlainText(text)) => div().child(text.clone()),
            Some(CompletionDocumentation::SingleLineAndMultiLinePlainText { plain_text: Some(text), .. }) => {
                div().child(text.clone())
            }
            Some(CompletionDocumentation::MultiLineMarkdown(source)) if !source.is_empty() => {
                let Some((false, markdown)) =
                    self.get_or_create_markdown(mat.candidate_id, Some(source), true, &completions, cx)
                else {
                    return None;
                };
                Self::render_markdown(markdown, window, cx)
            }
            None => {
                // Docs not resolved yet, but a cached entry may match `new_text` (markdown only).
                let Some((false, markdown)) =
                    self.get_or_create_markdown(mat.candidate_id, None, true, &completions, cx)
                else {
                    return None;
                };
                Self::render_markdown(markdown, window, cx)
            }
            Some(
                CompletionDocumentation::MultiLineMarkdown(_)
                | CompletionDocumentation::SingleLine(_)
                | CompletionDocumentation::Undocumented
                | CompletionDocumentation::SingleLineAndMultiLinePlainText { plain_text: None, .. },
            ) => return None,
        };

        Some(
            Popover::new()
                .child(
                    multiline_docs
                        .id("multiline_docs")
                        .px(MENU_ASIDE_X_PADDING / 2.)
                        .max_w(max_size.width)
                        .max_h(max_size.height)
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll_handle_aside)
                        .occlude(),
                )
                .into_any_element(),
        )
    }

    fn render_markdown(markdown: Entity<Markdown>, window: &Window, cx: &Context<Editor>) -> Div {
        let editor = cx.weak_entity();
        div().child(
            MarkdownElement::new(markdown, hover_markdown_style(window)).hide_code_block_copy_button().on_url_click(
                move |link, window, cx| {
                    open_markdown_url(
                        editor.read_with(cx, |editor, _| editor.workspace()).ok().flatten(),
                        &link,
                        window,
                        cx,
                    );
                },
            ),
        )
    }

    pub(crate) fn filter(
        &mut self,
        query: Arc<str>,
        query_end: text::Anchor,
        buffer: &Entity<Buffer>,
        provider: Option<Rc<dyn CompletionProvider>>,
        window: &Window,
        cx: &Context<Editor>,
    ) {
        self.cancel_filter.store(true, Ordering::Relaxed);
        self.cancel_filter = Arc::new(AtomicBool::new(false));
        let matches = self.do_async_filtering(query, query_end, buffer, cx);
        let id = self.id;
        self.filter_task = cx.spawn_in(window, async move |editor, cx| {
            let matches = matches.await;
            editor
                .update_in(cx, |editor, _, cx| {
                    // lint: expect(module_cycle)
                    editor.with_completions_menu_matching_id(id, |this| {
                        if let Some(this) = this {
                            this.set_filter_results(matches, provider.as_deref(), cx);
                        }
                    });
                })
                .ok();
        });
    }

    pub(crate) fn do_async_filtering(
        &self,
        query: Arc<str>,
        query_end: text::Anchor,
        buffer: &Entity<Buffer>,
        cx: &Context<Editor>,
    ) -> Task<CompletionMatchResults> {
        let buffer_snapshot = buffer.read(cx).snapshot();
        let background_executor = cx.background_executor().clone();
        let match_candidates = Arc::clone(&self.match_candidates);
        let label_match_candidates = Arc::clone(&self.label_match_state.candidates);
        let cancel_filter = Arc::clone(&self.cancel_filter);
        let default_query = Arc::clone(&query);

        let matches_task = cx.background_spawn(async move {
            // Each batch filters by the text from its `match_start`, and is ranked by it too.
            let batch_queries = match_candidates
                .iter()
                .map(|(query_start, _)| {
                    let query_for_batch = match query_start {
                        Some(start) => Arc::from(buffer_snapshot.text_for_range(*start..query_end).collect::<String>()),
                        None => Arc::clone(&default_query),
                    };
                    (*query_start, query_for_batch)
                })
                .collect::<Vec<_>>();

            let mut filter_match_results = vec![];
            let mut label_match_results = iter::repeat_n(None, label_match_candidates.len()).collect::<Box<[_]>>();
            for ((_, query), (_, match_candidates)) in batch_queries.iter().zip(match_candidates.iter()) {
                let case = Case::smart_if_uppercase_in(query);
                let filter_matches = fuzzy::match_strings_async(
                    match_candidates,
                    query,
                    case,
                    LengthPenalty::Off,
                    1000,
                    &cancel_filter,
                    background_executor.clone(),
                )
                .await;
                if query.is_empty() {
                    filter_match_results.extend(filter_matches);
                    continue;
                }

                // Filter text may differ from the label, so match the label separately for highlight positions; skipped
                // when the filter text is the label itself.
                let matching_label_candidates = filter_matches
                    .iter()
                    .filter_map(|filter_match| {
                        let label_candidate = label_match_candidates.get(filter_match.candidate_id)?;
                        (filter_match.string != label_candidate.string).then_some(label_candidate)
                    })
                    .collect::<Vec<_>>();
                if matching_label_candidates.is_empty() {
                    filter_match_results.extend(filter_matches);
                    continue;
                }
                let label_matches = fuzzy::match_strings_async(
                    &matching_label_candidates,
                    query,
                    case,
                    LengthPenalty::Off,
                    matching_label_candidates.len(),
                    &cancel_filter,
                    background_executor.clone(),
                )
                .await;
                for label_match in label_matches {
                    let candidate_id = label_match.candidate_id;
                    label_match_results[candidate_id] = Some(label_match);
                }
                filter_match_results.extend(filter_matches);
            }
            (
                CompletionMatchResults { filter_matches: filter_match_results, label_matches: label_match_results },
                batch_queries,
            )
        });

        let completions = Rc::clone(&self.completions);
        let sort_completions = self.sort_completions;
        cx.foreground_executor().spawn(async move {
            let (mut results, batch_queries) = matches_task.await;

            let completions_ref = completions.borrow();

            if sort_completions {
                results.filter_matches = Self::sort_string_matches(
                    results.filter_matches,
                    |match_start| {
                        batch_queries
                            .iter()
                            .find(|(start, _)| *start == match_start)
                            .map_or(&*query, |(_, query)| query)
                    },
                    &completions_ref,
                );
            }

            // Remove duplicate snippet prefixes (e.g., "cool code" will match
            // the text "c c" in two places; we should only show the longer one)
            let mut snippets_seen = FxHashSet::<(usize, usize)>::default();
            results.filter_matches.retain(|result| {
                match completions_ref[result.candidate_id].snippet_deduplication_key {
                    Some(key) => snippets_seen.insert(key),
                    None => true,
                }
            });

            results
        })
    }

    pub(crate) fn set_filter_results(
        &mut self,
        match_results: CompletionMatchResults,
        provider: Option<&dyn CompletionProvider>,
        cx: &mut Context<Editor>,
    ) {
        let CompletionMatchResults { filter_matches, label_matches } = match_results;
        let completions = self.completions.borrow();
        let mut entries: Vec<CompletionMenuEntry> = Vec::with_capacity(filter_matches.len());
        let mut last_group: Option<&CompletionGroup> = None;
        for mat in filter_matches {
            let group = completions[mat.candidate_id].group.as_ref();
            if group != last_group {
                if group.is_some() || last_group.is_some() {
                    if !entries.is_empty() {
                        entries.push(CompletionMenuEntry::Divider);
                    }
                    if let Some(label) = group.and_then(|g| g.label.as_ref()) {
                        entries.push(CompletionMenuEntry::GroupHeader(label.clone()));
                    }
                }
                last_group = group;
            }
            entries.push(CompletionMenuEntry::Match(mat));
        }
        drop(completions);
        *self.label_match_state.label_matches.borrow_mut() = label_matches;
        *self.entries.borrow_mut() = entries.into_boxed_slice();
        self.selected_item = self.find_selectable_entry(0, true).unwrap_or(0);
        self.handle_selection_changed(provider, cx);
    }

    /// `query_for_start` gives the query a completion was filtered by, from its `match_start`.
    fn sort_string_matches<'query>(
        mut matches: Vec<StringMatch>,
        query_for_start: impl Fn(Option<text::Anchor>) -> &'query str,
        completions: &[Completion],
    ) -> Vec<StringMatch> {
        #[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
        enum MatchTier<'a> {
            WordStartMatch {
                sort_exact: Reverse<i32>,
                sort_score: Reverse<OrderedFloat<f64>>,
                sort_positions: Vec<usize>,
                sort_exact_case_matches: Reverse<usize>,
                sort_text: Option<&'a str>,
                sort_kind: usize,
                sort_label: &'a str,
            },
            OtherMatch {
                sort_score: Reverse<OrderedFloat<f64>>,
            },
        }

        // The key allocates, so build it once per match.
        matches.sort_by_cached_key(|string_match| {
            let completion = &completions[string_match.candidate_id];
            let query = query_for_start(completion.match_start);
            let query_start_lower = query.chars().next().and_then(|c| c.to_lowercase().next());

            let sort_text = match &completion.source {
                CompletionSource::Lsp { lsp_completion, .. } => lsp_completion.sort_text.as_deref(),
                CompletionSource::Custom | CompletionSource::BufferWord { .. } => None,
            };

            let (sort_kind, sort_label) = completion.sort_key();

            let score = string_match.score;
            let sort_score = Reverse(OrderedFloat(score));

            // Snippets do their own first-letter matching logic elsewhere.
            let is_snippet = completion.is_snippet_kind();
            let query_start_doesnt_match_split_words = !is_snippet
                && query_start_lower.is_some_and(|query_char| {
                    // lint: expect(module_cycle)
                    !split_words(&string_match.string)
                        .any(|word| word.chars().next().and_then(|c| c.to_lowercase().next()) == Some(query_char))
                });

            if query_start_doesnt_match_split_words {
                MatchTier::OtherMatch { sort_score }
            } else {
                let sort_positions = string_match.positions.clone();
                let sort_exact_case_matches = Reverse(exact_case_match_count(query, string_match));
                // This exact matching won't work for multi-word snippets, but it's fine
                let sort_exact = Reverse(if completion.filter_text() == query { 1 } else { 0 });

                MatchTier::WordStartMatch {
                    sort_exact,
                    sort_score,
                    sort_positions,
                    sort_exact_case_matches,
                    sort_text,
                    sort_kind,
                    sort_label,
                }
            }
        });

        matches
    }

    pub(crate) fn preserve_markdown_cache(&mut self, prev_menu: &CompletionsMenu) {
        self.markdown_cache = Rc::clone(&prev_menu.markdown_cache);

        // Convert ForCandidate cache keys to ForCompletionMatch keys.
        let prev_completions = prev_menu.completions.borrow();
        self.markdown_cache.borrow_mut().retain_mut(|(key, _markdown)| match key {
            MarkdownCacheKey::ForCompletionMatch { .. } => true,
            MarkdownCacheKey::ForCandidate { candidate_id } => {
                if let Some(completion) = prev_completions.get(*candidate_id) {
                    match &completion.documentation {
                        Some(CompletionDocumentation::MultiLineMarkdown(source)) => {
                            *key = MarkdownCacheKey::ForCompletionMatch {
                                new_text: completion.new_text.clone(),
                                markdown_source: source.clone(),
                            };
                            true
                        }
                        _ => false,
                    }
                } else {
                    false
                }
            }
        });
    }
}

fn render_completion_kind_letter(kind: Option<CompletionItemKind>, item_ix: usize, style: &EditorStyle) -> AnyElement {
    let badge = div()
        .flex_none()
        .w(IconSize::XSmall.rems())
        .text_center()
        .text_size(rems_from_px(11_f32))
        .line_height(rems_from_px(14_f32));

    let Some(kind) = kind else {
        return badge.into_any_element();
    };
    let Some(letter) = completion_kind_letter(kind) else {
        return badge.into_any_element();
    };

    let color = completion_kind_highlight_name(kind)
        .and_then(|name| {
            style.syntax.style_for_name(name).or_else(|| {
                let (parent, _) = name.rsplit_once('.')?;
                style.syntax.style_for_name(parent)
            })
        })
        .and_then(|hl| hl.color);

    badge
        .id(("completion-kind", item_ix))
        .tooltip(Tooltip::text(completion_kind_name(kind)))
        .child(letter)
        .when_some(color, Styled::text_color)
        .into_any_element()
}

const fn completion_kind_name(kind: CompletionItemKind) -> &'static str {
    match kind {
        CompletionItemKind::TEXT => "Text",
        CompletionItemKind::METHOD => "Method",
        CompletionItemKind::FUNCTION => "Function",
        CompletionItemKind::CONSTRUCTOR => "Constructor",
        CompletionItemKind::FIELD => "Field",
        CompletionItemKind::VARIABLE => "Variable",
        CompletionItemKind::CLASS => "Class",
        CompletionItemKind::INTERFACE => "Interface",
        CompletionItemKind::MODULE => "Module",
        CompletionItemKind::PROPERTY => "Property",
        CompletionItemKind::UNIT => "Unit",
        CompletionItemKind::VALUE => "Value",
        CompletionItemKind::ENUM => "Enum",
        CompletionItemKind::KEYWORD => "Keyword",
        CompletionItemKind::SNIPPET => "Snippet",
        CompletionItemKind::COLOR => "Color",
        CompletionItemKind::FILE => "File",
        CompletionItemKind::REFERENCE => "Reference",
        CompletionItemKind::FOLDER => "Folder",
        CompletionItemKind::ENUM_MEMBER => "Enum Member",
        CompletionItemKind::CONSTANT => "Constant",
        CompletionItemKind::STRUCT => "Struct",
        CompletionItemKind::EVENT => "Event",
        CompletionItemKind::OPERATOR => "Operator",
        CompletionItemKind::TYPE_PARAMETER => "Type Parameter",
        _ => "Unknown",
    }
}

#[expect(clippy::match_same_arms, reason = "lookup table")]
const fn completion_kind_letter(kind: CompletionItemKind) -> Option<&'static str> {
    Some(match kind {
        CompletionItemKind::TEXT => "t",
        CompletionItemKind::METHOD => "m",
        CompletionItemKind::FUNCTION => "f",
        CompletionItemKind::CONSTRUCTOR => "C",
        CompletionItemKind::FIELD => "f",
        CompletionItemKind::VARIABLE => "v",
        CompletionItemKind::CLASS => "c",
        CompletionItemKind::INTERFACE => "i",
        CompletionItemKind::MODULE => "M",
        CompletionItemKind::PROPERTY => "p",
        CompletionItemKind::UNIT => "u",
        CompletionItemKind::VALUE => "v",
        CompletionItemKind::ENUM => "e",
        CompletionItemKind::KEYWORD => "k",
        CompletionItemKind::SNIPPET => "s",
        CompletionItemKind::COLOR => "c",
        CompletionItemKind::FILE => "F",
        CompletionItemKind::REFERENCE => "r",
        CompletionItemKind::FOLDER => "D",
        CompletionItemKind::ENUM_MEMBER => "e",
        CompletionItemKind::CONSTANT => "c",
        CompletionItemKind::STRUCT => "S",
        CompletionItemKind::EVENT => "E",
        CompletionItemKind::OPERATOR => "o",
        CompletionItemKind::TYPE_PARAMETER => "T",
        _ => return None,
    })
}

#[expect(clippy::match_same_arms, reason = "lookup table")]
const fn completion_kind_highlight_name(kind: CompletionItemKind) -> Option<&'static str> {
    Some(match kind {
        CompletionItemKind::CLASS => "type",
        CompletionItemKind::CONSTANT => "constant",
        CompletionItemKind::CONSTRUCTOR => "constructor",
        CompletionItemKind::ENUM => "enum",
        CompletionItemKind::ENUM_MEMBER => "variant",
        CompletionItemKind::FIELD => "property",
        CompletionItemKind::FUNCTION => "function",
        CompletionItemKind::INTERFACE => "type",
        CompletionItemKind::METHOD => "function.method",
        CompletionItemKind::MODULE => "namespace",
        CompletionItemKind::OPERATOR => "operator",
        CompletionItemKind::PROPERTY => "property",
        CompletionItemKind::STRUCT => "type",
        CompletionItemKind::TYPE_PARAMETER => "type",
        CompletionItemKind::VARIABLE => "variable",
        CompletionItemKind::KEYWORD => "keyword",
        CompletionItemKind::SNIPPET => "string",
        _ => return None,
    })
}

#[allow(clippy::type_complexity)]
fn split_completion_label<'a>(
    text: &'a str,
    filter_range: &Range<usize>,
    highlights: &[(Range<usize>, HighlightStyle)],
) -> ((&'a str, Vec<(Range<usize>, HighlightStyle)>), (&'a str, Vec<(Range<usize>, HighlightStyle)>)) {
    let (main_text, suffix_text) = text.split_at(filter_range.end);
    let main_highlights = highlights
        .iter()
        .filter_map(|(range, highlight)| {
            if range.start >= filter_range.end {
                return None;
            }
            let clamped_end = range.end.min(filter_range.end);
            Some((range.start..clamped_end, *highlight))
        })
        .collect();
    let suffix_highlights = highlights
        .iter()
        .filter_map(|(range, highlight)| {
            if range.end <= filter_range.end {
                return None;
            }
            let shifted_start = range.start.saturating_sub(filter_range.end);
            let shifted_end = range.end - filter_range.end;
            let mut highlight = *highlight;
            if highlight.color.is_none() {
                highlight.fade_out = None;
            }
            Some((shifted_start..shifted_end, highlight))
        })
        .collect();
    ((main_text, main_highlights), (suffix_text, suffix_highlights))
}

fn exact_case_match_count(query: &str, string_match: &StringMatch) -> usize {
    let mut exact_matches = 0;
    let mut query_chars = query.chars();
    let mut next_query_char = query_chars.next();
    let mut matched_positions = string_match.positions.iter().copied().peekable();

    for (index, candidate_char) in string_match.string.char_indices() {
        if matched_positions.peek() == Some(&index) {
            let Some(query_char) = next_query_char else {
                break;
            };

            if query_char == candidate_char {
                exact_matches += 1;
            }

            matched_positions.next();
            next_query_char = query_chars.next();
        }
    }

    exact_matches
}

#[derive(Clone)]
pub(crate) struct AvailableCodeAction {
    pub(crate) action: CodeAction,
    pub(crate) provider: Rc<dyn CodeActionProvider>,
}

#[derive(Clone)]
pub(crate) struct CodeActionContents {
    tasks: Option<Rc<ResolvedTasks>>,
    actions: Option<Rc<[AvailableCodeAction]>>,
}

impl CodeActionContents {
    pub(crate) fn new(tasks: Option<ResolvedTasks>, actions: Option<Rc<[AvailableCodeAction]>>) -> Self {
        Self { tasks: tasks.map(Rc::new), actions }
    }

    pub(crate) fn tasks(&self) -> Option<&ResolvedTasks> {
        self.tasks.as_deref()
    }

    fn len(&self) -> usize {
        let tasks_len = self.tasks.as_ref().map_or(0, |tasks| tasks.tasks.len());
        let code_actions_len = self.actions.as_ref().map_or(0, |actions| actions.len());
        tasks_len + code_actions_len
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn iter(&self) -> impl Iterator<Item = CodeActionsItem> + '_ {
        self.tasks.iter().flat_map(|tasks| tasks.tasks.iter().map(|task| CodeActionsItem::Task(task.clone()))).chain(
            self.actions.iter().flat_map(|actions| {
                actions.iter().map(|available| CodeActionsItem::CodeAction {
                    action: available.action.clone(),
                    provider: Rc::clone(&available.provider),
                })
            }),
        )
    }

    pub(crate) fn get(&self, mut index: usize) -> Option<CodeActionsItem> {
        if let Some(tasks) = &self.tasks {
            if let Some(task) = tasks.tasks.get(index) {
                return Some(CodeActionsItem::Task(task.clone()));
            }
            index -= tasks.tasks.len();
        }
        if let Some(actions) = &self.actions
            && let Some(available) = actions.get(index)
        {
            return Some(CodeActionsItem::CodeAction {
                action: available.action.clone(),
                provider: Rc::clone(&available.provider),
            });
        }

        None
    }
}

#[derive(Clone)]
pub(crate) enum CodeActionsItem {
    Task(SpawnInTerminal),
    CodeAction { action: CodeAction, provider: Rc<dyn CodeActionProvider> },
}

impl CodeActionsItem {
    pub(crate) fn label(&self) -> String {
        match self {
            Self::CodeAction { action, .. } => action.lsp_action.title().to_owned(),
            Self::Task(task) => task.full_label.clone(),
        }
    }

    fn menu_label(&self) -> String {
        match self {
            Self::CodeAction { action, .. } => action.lsp_action.title().replace('\n', ""),
            Self::Task(task) => task.full_label.replace('\n', ""),
        }
    }
}

pub(crate) struct CodeActionsMenu {
    pub(crate) actions: CodeActionContents,
    pub(crate) buffer: Entity<Buffer>,
    pub(crate) selected_item: usize,
    pub(crate) scroll_handle: UniformListScrollHandle,
    pub(crate) deployed_from: Option<CodeActionSource>,
}

impl CodeActionsMenu {
    fn select_first(&mut self, cx: &mut Context<Editor>) {
        self.selected_item = if self.scroll_handle.y_flipped() { self.actions.len() - 1 } else { 0 };
        self.scroll_handle.scroll_to_item(self.selected_item, ScrollStrategy::Top);
        cx.notify();
    }

    fn select_last(&mut self, cx: &mut Context<Editor>) {
        self.selected_item = if self.scroll_handle.y_flipped() { 0 } else { self.actions.len() - 1 };
        self.scroll_handle.scroll_to_item(self.selected_item, ScrollStrategy::Top);
        cx.notify();
    }

    fn select_prev(&mut self, cx: &mut Context<Editor>) {
        self.selected_item =
            if self.scroll_handle.y_flipped() { self.next_match_index() } else { self.prev_match_index() };
        self.scroll_handle.scroll_to_item(self.selected_item, ScrollStrategy::Top);
        cx.notify();
    }

    fn select_next(&mut self, cx: &mut Context<Editor>) {
        self.selected_item =
            if self.scroll_handle.y_flipped() { self.prev_match_index() } else { self.next_match_index() };
        self.scroll_handle.scroll_to_item(self.selected_item, ScrollStrategy::Top);
        cx.notify();
    }

    fn prev_match_index(&self) -> usize {
        if self.selected_item > 0 { self.selected_item - 1 } else { self.actions.len() - 1 }
    }

    fn next_match_index(&self) -> usize {
        if self.selected_item + 1 < self.actions.len() { self.selected_item + 1 } else { 0 }
    }

    pub(crate) fn visible(&self) -> bool {
        !self.actions.is_empty()
    }

    const fn origin(&self) -> ContextMenuOrigin {
        match &self.deployed_from {
            Some(CodeActionSource::Indicator(row) | CodeActionSource::RunMenu(row)) => {
                ContextMenuOrigin::GutterIndicator(DisplayRow(*row))
            }
            None => ContextMenuOrigin::Cursor,
        }
    }

    fn render(
        &self,
        _style: &EditorStyle,
        max_height_in_lines: u32,
        window: &Window,
        cx: &Context<Editor>,
    ) -> AnyElement {
        let actions = self.actions.clone();
        let selected_item = self.selected_item;

        let list = uniform_list(
            "code_actions_menu",
            self.actions.len(),
            cx.processor(move |_this, range: Range<usize>, _, cx| {
                actions
                    .iter()
                    .skip(range.start)
                    .take(range.end - range.start)
                    .enumerate()
                    .map(|(ix, action)| {
                        let item_ix = range.start + ix;
                        let selected = item_ix == selected_item;
                        let colors = theme::theme().colors();

                        ListItem::new(item_ix)
                            .inset(true)
                            .toggle_state(selected)
                            .overflow_x()
                            .child(
                                div()
                                    .min_w(CODE_ACTION_MENU_MIN_WIDTH)
                                    .max_w(CODE_ACTION_MENU_MAX_WIDTH)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .when(selected, |this| this.text_color(colors.text_accent))
                                    .child(action.menu_label()),
                            )
                            .on_click(cx.listener(move |editor, _, window, cx| {
                                cx.stop_propagation();
                                // lint: expect(module_cycle)
                                if let Some(task) = editor.confirm_code_action(
                                    &ConfirmCodeAction { item_ix: Some(item_ix) },
                                    window,
                                    cx,
                                ) {
                                    cx.spawn(async move |_, _| {
                                        if let Err(error) = task.await {
                                            log::error!("{error:#}");
                                        }
                                    })
                                    .detach();
                                }
                            }))
                    })
                    .collect()
            }),
        )
        .occlude()
        .max_h(max_height_in_lines as f32 * window.line_height())
        .track_scroll(&self.scroll_handle)
        .with_width_from_item(
            self.actions
                .iter()
                .enumerate()
                .max_by_key(|(_, action)| match action {
                    CodeActionsItem::Task(task) => task.full_label.chars().count(),
                    CodeActionsItem::CodeAction { action, .. } => action.lsp_action.title().chars().count(),
                })
                .map(|(ix, _)| ix),
        )
        .with_sizing_behavior(ListSizingBehavior::Infer);

        Popover::new().child(list).into_any_element()
    }

    fn render_aside(&self, max_size: Size<Pixels>, window: &Window, _cx: &mut Context<Editor>) -> Option<AnyElement> {
        let action = self.actions.get(self.selected_item)?;

        let label = action.menu_label();
        let text_system = window.text_system();
        let mut line_wrapper = text_system
            .line_wrapper(&window.text_style().font(), window.text_style().font_size.to_pixels(window.rem_size()));
        let is_truncated =
            line_wrapper.should_truncate_line(&label, CODE_ACTION_MENU_MAX_WIDTH, "…", gpui::TruncateFrom::End);

        is_truncated?;

        Some(
            Popover::new()
                .child(
                    div()
                        .child(label)
                        .id("code_actions_menu_extended")
                        .px(MENU_ASIDE_X_PADDING / 2.)
                        .max_w(max_size.width)
                        .max_h(max_size.height)
                        .occlude(),
                )
                .into_any_element(),
        )
    }
}

fn expanded_and_wrapped_usize_range(
    range: Range<usize>,
    additional_before: usize,
    additional_after: usize,
    wrap_length: usize,
) -> impl Iterator<Item = usize> {
    let start_wraps = range.start < additional_before;
    let end_wraps = wrap_length < range.end + additional_after;
    if start_wraps && end_wraps {
        (0..wrap_length).chain(0..0)
    } else if start_wraps {
        let wrapped_start = (range.start + wrap_length).saturating_sub(additional_before);
        if wrapped_start <= range.end {
            (0..wrap_length).chain(0..0)
        } else {
            (0..range.end + additional_after).chain(wrapped_start..wrap_length)
        }
    } else if end_wraps {
        let wrapped_end = range.end + additional_after - wrap_length;
        if range.start <= wrapped_end {
            (0..wrap_length).chain(0..0)
        } else {
            (0..wrapped_end).chain(range.start - additional_before..wrap_length)
        }
    } else {
        ((range.start - additional_before)..(range.end + additional_after)).chain(0..0)
    }
}

/// Each step is modulo `wrap_length` and bounded by `additional_before`/`additional_after`;
/// overlap from wrapping is not emitted twice.
fn wrapped_usize_outward_from(
    start: usize,
    additional_before: usize,
    additional_after: usize,
    wrap_length: usize,
) -> impl Iterator<Item = usize> {
    let mut count = 0;
    let mut after_offset = 1;
    let mut before_offset = 1;

    iter::from_fn(move || {
        count += 1;
        if count > wrap_length {
            None
        } else if count == 1 {
            Some(start % wrap_length)
        } else if after_offset <= additional_after && after_offset <= before_offset {
            let value = (start + after_offset) % wrap_length;
            after_offset += 1;
            Some(value)
        } else if before_offset <= additional_before {
            let value = (start + wrap_length - before_offset) % wrap_length;
            before_offset += 1;
            Some(value)
        } else if after_offset <= additional_after {
            let value = (start + after_offset) % wrap_length;
            after_offset += 1;
            Some(value)
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use fuzzy::StringMatch;
    use language::CodeLabel;
    use project::Completion;
    use project::CompletionSource;
    use text::Anchor;
    use text::BufferId;

    use super::CompletionsMenu;
    use super::expanded_and_wrapped_usize_range;
    use super::wrapped_usize_outward_from;

    fn completion(label: &str) -> Completion {
        Completion {
            replace_range: Anchor::min_min_range_for_buffer(BufferId::new(1).unwrap()),
            new_text: label.to_owned(),
            label: CodeLabel::plain(label.to_owned(), None),
            documentation: None,
            source: CompletionSource::Custom,
            match_start: None,
            snippet_deduplication_key: None,
            insert_text_mode: None,
            confirm: None,
            group: None,
        }
    }

    #[test]
    fn sort_keeps_order_of_equal_keys() {
        // Overloads share their label, so their sort keys are equal. An unstable sort only
        // reorders equal elements in longer slices, hence the number of overloads.
        let functions = ["eprint", "println", "print"];
        let completions = (0..16).flat_map(|_| functions.map(completion)).collect::<Vec<_>>();
        let matches = completions
            .iter()
            .enumerate()
            .map(|(candidate_id, completion)| StringMatch {
                candidate_id,
                score: 1.,
                positions: Vec::new(),
                string: completion.label.text.clone().into(),
            })
            .collect::<Vec<_>>();

        let sorted = CompletionsMenu::sort_string_matches(matches, |_| "print", &completions);

        // The exact match goes first and the match that doesn't start a word goes last;
        // equal labels keep their input order.
        let mut expected = Vec::new();
        for function in ["print", "println", "eprint"] {
            expected.extend((0..completions.len()).filter(|&ix| completions[ix].label.text == function));
        }
        assert_eq!(sorted.iter().map(|m| m.candidate_id).collect::<Vec<_>>(), expected);
    }

    #[test]
    fn sort_ranks_by_the_query_each_completion_was_filtered_by() {
        let start = Anchor::min_min_range_for_buffer(BufferId::new(1).unwrap()).start;
        let completions =
            ["Print", "print"].map(|label| Completion { match_start: Some(start), ..completion(label) }).to_vec();
        let matches = completions
            .iter()
            .enumerate()
            .map(|(candidate_id, completion)| StringMatch {
                candidate_id,
                score: 1.,
                positions: Vec::new(),
                string: completion.label.text.clone().into(),
            })
            .collect::<Vec<_>>();

        // The word under the cursor ("x") would rank neither as a word start match; the
        // completions' own query makes "print" the exact match.
        let sorted = CompletionsMenu::sort_string_matches(
            matches,
            |match_start| if match_start == Some(start) { "print" } else { "x" },
            &completions,
        );
        assert_eq!(sorted.iter().map(|m| m.candidate_id).collect::<Vec<_>>(), [1, 0]);
    }

    #[test]
    fn expanded_and_wrapped_usize_range_wraps_around() {
        let collect =
            |range, before, after, len| expanded_and_wrapped_usize_range(range, before, after, len).collect::<Vec<_>>();
        assert_eq!(collect(2..3, 1, 1, 10), vec![1, 2, 3]);
        assert_eq!(collect(0..1, 2, 1, 10), vec![0, 1, 8, 9]);
        assert_eq!(collect(8..9, 1, 2, 10), vec![0, 7, 8, 9]);
        assert_eq!(collect(0..1, 5, 5, 4), vec![0, 1, 2, 3]);
    }

    #[test]
    fn wrapped_usize_outward_from_alternates_and_wraps() {
        let collect =
            |start, before, after, len| wrapped_usize_outward_from(start, before, after, len).collect::<Vec<_>>();
        assert_eq!(collect(5, 2, 2, 10), vec![5, 6, 4, 7, 3]);
        assert_eq!(collect(0, 1, 1, 10), vec![0, 1, 9]);
        assert_eq!(collect(1, 5, 5, 3), vec![1, 2, 0]);
        assert_eq!(collect(3, 0, 2, 10), vec![3, 4, 5]);
    }
}
