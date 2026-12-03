use std::any::Any;
use std::hash::Hash;
use std::hash::Hasher;
use std::sync::Arc;

use gpui::AnyView;
use gpui::App;
use gpui::Context;
use gpui::Entity;
use gpui::EventEmitter;
use gpui::Pixels;
use gpui::Subscription;
use gpui::Task;
use gpui::WeakEntity;
use gpui::Window;
use language::Capability;
use project::search::SearchQuery;

use crate::ItemHandle;
use crate::item::Item;
use crate::item::WeakItemHandle;

/// A search result list with its match type erased, so the search bar can hold
/// matches from any [`SearchableItem`].
pub struct AnyMatches {
    matches: Box<dyn Any + Send>,
    len: usize,
}

impl AnyMatches {
    fn new<T: Any + Send>(matches: Vec<T>) -> Self {
        Self { len: matches.len(), matches: Box::new(matches) }
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn downcast_ref<T: Any>(&self) -> Option<&[T]> {
        self.matches.downcast_ref::<Vec<T>>().map(Vec::as_slice)
    }
}

/// When to populate a new search's query from the text under the cursor.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SeedQuery {
    /// Selected text, else the word under the cursor.
    Always,
    /// Only selected text.
    Selection,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchToken(u64);

impl SearchToken {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(&self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone)]
pub enum SearchEvent {
    MatchesInvalidated,
    ActiveMatchChanged,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Direction {
    Prev,
    #[default]
    Next,
}

impl Direction {
    pub const fn opposite(&self) -> Self {
        match self {
            Direction::Prev => Direction::Next,
            Direction::Next => Direction::Prev,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SearchOptions {
    pub case: bool,
    pub regex: bool,
    /// Specifies whether the  supports search & replace.
    pub replacement: bool,
    pub select_all: bool,
    pub find_in_results: bool,
}

impl SearchOptions {
    /// Replace edits the item, so it is only offered on editable items.
    const fn for_capability(self, capability: Capability) -> SearchOptions {
        SearchOptions { replacement: self.replacement && capability.editable(), ..self }
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub struct SelectSearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
}

pub trait SearchableItem: Item + EventEmitter<SearchEvent> {
    type Match: Any + Sync + Send + Clone;

    fn supported_options(&self) -> SearchOptions {
        SearchOptions { case: true, regex: true, replacement: true, select_all: true, find_in_results: false }
    }

    fn search_bar_visibility_changed(&mut self, _visible: bool, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// Width of what the item keeps along its right edge (a minimap) that the floating search
    /// bar stays clear of.
    fn search_bar_right_inset(&self, _cx: &App) -> Pixels {
        Pixels::ZERO
    }

    /// Whether the search bar is always shown, docked in the toolbar row, instead of floating
    /// over the item on demand.
    fn search_bar_docked(&self, _cx: &App) -> bool {
        false
    }

    fn get_matches(&self, _window: &mut Window, _: &mut App) -> (Vec<Self::Match>, SearchToken) {
        (Vec::new(), SearchToken::default())
    }
    fn clear_matches(&mut self, window: &mut Window, cx: &mut Context<Self>);
    fn update_matches(
        &mut self,
        matches: &[Self::Match],
        active_match_index: Option<usize>,
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
    fn query_suggestion(
        &mut self,
        seed_query_override: Option<SeedQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> String;
    fn activate_match(
        &mut self,
        index: usize,
        matches: &[Self::Match],
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
    fn select_matches(
        &mut self,
        matches: &[Self::Match],
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
    fn replace(
        &mut self,
        _: &Self::Match,
        _: &SearchQuery,
        _token: SearchToken,
        _window: &mut Window,
        _: &mut Context<Self>,
    );
    fn replace_all(
        &mut self,
        matches: &mut dyn Iterator<Item = &Self::Match>,
        query: &SearchQuery,
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for item in matches {
            self.replace(item, query, token, window, cx);
        }
    }
    fn match_index_for_direction(
        &mut self,
        matches: &[Self::Match],
        current_index: usize,
        direction: Direction,
        count: usize,
        _token: SearchToken,
        _window: &mut Window,
        _: &mut Context<Self>,
    ) -> usize {
        match direction {
            Direction::Prev => {
                let count = count % matches.len();
                if current_index >= count { current_index - count } else { matches.len() - (count - current_index) }
            }
            Direction::Next => (current_index + count) % matches.len(),
        }
    }
    fn find_matches(
        &mut self,
        query: Arc<SearchQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Vec<Self::Match>>;

    fn find_matches_with_token(
        &mut self,
        query: Arc<SearchQuery>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<(Vec<Self::Match>, SearchToken)> {
        let matches = self.find_matches(query, window, cx);
        cx.spawn(async move |_, _| (matches.await, SearchToken::default()))
    }

    fn active_match_index(
        &mut self,
        direction: Direction,
        matches: &[Self::Match],
        token: SearchToken,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<usize>;
    fn set_select_search_options(&mut self, _: Option<SelectSearchOptions>, _: &mut Context<Self>) {}
}

pub trait SearchableItemHandle: ItemHandle {
    fn downgrade(&self) -> Box<dyn WeakSearchableItemHandle>;
    fn supported_options(&self, cx: &App) -> SearchOptions;
    #[allow(clippy::type_complexity)]
    fn subscribe_to_search_events(
        &self,
        window: &mut Window,
        cx: &mut App,
        handler: Box<dyn Fn(&SearchEvent, &mut Window, &mut App) + Send>,
    ) -> Subscription;
    fn clear_matches(&self, window: &mut Window, cx: &mut App);
    fn update_matches(
        &self,
        matches: &AnyMatches,
        active_match_index: Option<usize>,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    );
    fn query_suggestion(&self, seed_query_override: Option<SeedQuery>, window: &mut Window, cx: &mut App) -> String;
    fn activate_match(&self, index: usize, matches: &AnyMatches, token: SearchToken, window: &mut Window, cx: &mut App);
    fn select_matches(&self, matches: &AnyMatches, token: SearchToken, window: &mut Window, cx: &mut App);
    fn replace(
        &self,
        index: usize,
        matches: &AnyMatches,
        query: &SearchQuery,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    );
    fn replace_all(
        &self,
        matches: &AnyMatches,
        query: &SearchQuery,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    );
    fn match_index_for_direction(
        &self,
        matches: &AnyMatches,
        current_index: usize,
        direction: Direction,
        count: usize,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) -> usize;
    fn find_matches_with_token(
        &self,
        query: Arc<SearchQuery>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<(AnyMatches, SearchToken)>;
    fn active_match_index(
        &self,
        direction: Direction,
        matches: &AnyMatches,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<usize>;
    fn search_bar_visibility_changed(&self, visible: bool, window: &mut Window, cx: &mut App);
    fn search_bar_right_inset(&self, cx: &App) -> Pixels;
    fn search_bar_docked(&self, cx: &App) -> bool;

    fn set_select_search_options(&self, search_options: Option<SelectSearchOptions>, cx: &mut App);
}

impl<T: SearchableItem> SearchableItemHandle for Entity<T> {
    fn downgrade(&self) -> Box<dyn WeakSearchableItemHandle> {
        Box::new(self.downgrade())
    }

    fn supported_options(&self, cx: &App) -> SearchOptions {
        let item = self.read(cx);
        item.supported_options().for_capability(item.capability(cx))
    }

    #[allow(clippy::type_complexity)]
    fn subscribe_to_search_events(
        &self,
        window: &mut Window,
        cx: &mut App,
        handler: Box<dyn Fn(&SearchEvent, &mut Window, &mut App) + Send>,
    ) -> Subscription {
        window.subscribe(self, cx, move |_, event: &SearchEvent, window, cx| handler(event, window, cx))
    }

    fn clear_matches(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |this, cx| this.clear_matches(window, cx));
    }
    fn update_matches(
        &self,
        matches: &AnyMatches,
        active_match_index: Option<usize>,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) {
        let matches = matches.downcast_ref().expect("matches have the item's match type");
        self.update(cx, |this, cx| this.update_matches(matches, active_match_index, token, window, cx));
    }
    fn query_suggestion(&self, seed_query_override: Option<SeedQuery>, window: &mut Window, cx: &mut App) -> String {
        self.update(cx, |this, cx| this.query_suggestion(seed_query_override, window, cx))
    }
    fn activate_match(
        &self,
        index: usize,
        matches: &AnyMatches,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) {
        let matches = matches.downcast_ref().expect("matches have the item's match type");
        self.update(cx, |this, cx| this.activate_match(index, matches, token, window, cx));
    }

    fn select_matches(&self, matches: &AnyMatches, token: SearchToken, window: &mut Window, cx: &mut App) {
        let matches = matches.downcast_ref().expect("matches have the item's match type");
        self.update(cx, |this, cx| this.select_matches(matches, token, window, cx));
    }

    fn match_index_for_direction(
        &self,
        matches: &AnyMatches,
        current_index: usize,
        direction: Direction,
        count: usize,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) -> usize {
        let matches = matches.downcast_ref().expect("matches have the item's match type");
        self.update(cx, |this, cx| {
            this.match_index_for_direction(matches, current_index, direction, count, token, window, cx)
        })
    }
    fn find_matches_with_token(
        &self,
        query: Arc<SearchQuery>,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<(AnyMatches, SearchToken)> {
        let matches_with_token = self.update(cx, |this, cx| this.find_matches_with_token(query, window, cx));
        window.spawn(cx, async |_| {
            let (matches, token) = matches_with_token.await;
            (AnyMatches::new(matches), token)
        })
    }
    fn active_match_index(
        &self,
        direction: Direction,
        matches: &AnyMatches,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<usize> {
        let matches = matches.downcast_ref()?;
        self.update(cx, |this, cx| this.active_match_index(direction, matches, token, window, cx))
    }

    fn replace(
        &self,
        index: usize,
        matches: &AnyMatches,
        query: &SearchQuery,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) {
        let matches = matches.downcast_ref().expect("matches have the item's match type");
        self.update(cx, |this, cx| this.replace(&matches[index], query, token, window, cx));
    }

    fn replace_all(
        &self,
        matches: &AnyMatches,
        query: &SearchQuery,
        token: SearchToken,
        window: &mut Window,
        cx: &mut App,
    ) {
        let matches = matches.downcast_ref().expect("matches have the item's match type");
        self.update(cx, |this, cx| this.replace_all(&mut matches.iter(), query, token, window, cx));
    }

    fn search_bar_visibility_changed(&self, visible: bool, window: &mut Window, cx: &mut App) {
        self.update(cx, |this, cx| this.search_bar_visibility_changed(visible, window, cx));
    }

    fn search_bar_right_inset(&self, cx: &App) -> Pixels {
        self.read(cx).search_bar_right_inset(cx)
    }

    fn search_bar_docked(&self, cx: &App) -> bool {
        self.read(cx).search_bar_docked(cx)
    }

    fn set_select_search_options(&self, search_options: Option<SelectSearchOptions>, cx: &mut App) {
        self.update(cx, |this, cx| this.set_select_search_options(search_options, cx));
    }
}

impl From<Box<dyn SearchableItemHandle>> for AnyView {
    fn from(this: Box<dyn SearchableItemHandle>) -> Self {
        this.to_any_view()
    }
}

impl From<&Box<dyn SearchableItemHandle>> for AnyView {
    fn from(this: &Box<dyn SearchableItemHandle>) -> Self {
        this.to_any_view()
    }
}

impl PartialEq for Box<dyn SearchableItemHandle> {
    fn eq(&self, other: &Self) -> bool {
        self.item_id() == other.item_id()
    }
}

impl Eq for Box<dyn SearchableItemHandle> {}

pub trait WeakSearchableItemHandle: WeakItemHandle {
    fn upgrade(&self, cx: &App) -> Option<Box<dyn SearchableItemHandle>>;
}

impl<T: SearchableItem> WeakSearchableItemHandle for WeakEntity<T> {
    fn upgrade(&self, _cx: &App) -> Option<Box<dyn SearchableItemHandle>> {
        Some(Box::new(self.upgrade()?))
    }
}

impl PartialEq for Box<dyn WeakSearchableItemHandle> {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id()
    }
}

impl Eq for Box<dyn WeakSearchableItemHandle> {}

impl Hash for Box<dyn WeakSearchableItemHandle> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.id().hash(state);
    }
}

#[cfg(test)]
mod tests {
    use language::Capability;

    use super::AnyMatches;
    use super::SearchOptions;

    #[test]
    fn for_capability() {
        let options = |replacement: bool| SearchOptions { replacement, ..SearchOptions::default() };

        assert!(options(true).for_capability(Capability::ReadWrite).replacement);
        assert!(!options(true).for_capability(Capability::ReadOnly).replacement);
        assert!(!options(false).for_capability(Capability::ReadWrite).replacement);
    }

    #[test]
    fn len_and_downcast() {
        let matches = AnyMatches::new(vec![1_u32, 2, 3]);
        assert_eq!(matches.len(), 3);
        assert!(!matches.is_empty());
        assert_eq!(matches.downcast_ref::<u32>(), Some(&[1, 2, 3][..]));
        assert_eq!(matches.downcast_ref::<u64>(), None);
    }

    #[test]
    fn empty() {
        let matches = AnyMatches::new(Vec::<String>::new());
        assert!(matches.is_empty());
        assert_eq!(matches.downcast_ref::<String>(), Some(&[][..]));
    }
}
