use std::collections::VecDeque;

/// Determines the behavior to use when inserting a new query into the search history.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub enum QueryInsertionBehavior {
    #[default]
    /// Always insert the query to the search history.
    AlwaysInsert,
    /// Replace the previous query in the search history, if the new query contains the previous query.
    ReplacePreviousIfContains,
}

/// May point at the wrong query once the history overflows and old entries are overwritten.
#[derive(Default, Debug, Clone, PartialEq, Eq, Hash)]
pub struct SearchHistoryCursor {
    selection: Option<usize>,
    draft: Option<String>,
}

impl SearchHistoryCursor {
    /// Takes the stored draft query, if any.
    pub const fn take_draft(&mut self) -> Option<String> {
        self.draft.take()
    }
}

#[derive(Debug, Clone)]
pub struct SearchHistory {
    history: VecDeque<String>,
    max_history_len: Option<usize>,
    insertion_behavior: QueryInsertionBehavior,
}

impl SearchHistory {
    pub const fn new(max_history_len: Option<usize>, insertion_behavior: QueryInsertionBehavior) -> Self {
        SearchHistory { max_history_len, insertion_behavior, history: VecDeque::new() }
    }

    pub fn add(&mut self, cursor: &mut SearchHistoryCursor, search_string: String) {
        cursor.draft = None;

        if self.insertion_behavior == QueryInsertionBehavior::ReplacePreviousIfContains
            && let Some(previously_searched) = self.history.back_mut()
            && search_string.contains(previously_searched.as_str())
        {
            *previously_searched = search_string;
            cursor.selection = Some(self.history.len() - 1);
            return;
        }

        if let Some(max_history_len) = self.max_history_len
            && self.history.len() >= max_history_len
        {
            self.history.pop_front();
        }
        self.history.push_back(search_string);

        cursor.selection = Some(self.history.len() - 1);
    }

    pub fn next(&mut self, cursor: &mut SearchHistoryCursor) -> Option<&str> {
        let selected = cursor.selection?;
        let next_index = selected + 1;

        let next = self.history.get(next_index)?;
        cursor.selection = Some(next_index);
        Some(next)
    }

    pub fn current(&self, cursor: &SearchHistoryCursor) -> Option<&str> {
        let selected_ix = cursor.selection?;
        self.history.get(selected_ix).map(String::as_str)
    }

    /// Uses the last entry without a cursor; a `current_query` differing from the cursor's entry is saved
    /// as a draft to restore later.
    pub fn previous(&mut self, cursor: &mut SearchHistoryCursor, current_query: &str) -> Option<&str> {
        let matches_history =
            cursor.selection.and_then(|i| self.history.get(i)).is_some_and(|entry| entry == current_query);
        if !matches_history {
            cursor.draft = Some(current_query.to_owned());
        }

        let prev_index = match cursor.selection {
            Some(index) => index.checked_sub(1)?,
            None => self.history.len().checked_sub(1)?,
        };

        let previous = self.history.get(prev_index)?;
        cursor.selection = Some(prev_index);
        Some(previous)
    }
}
