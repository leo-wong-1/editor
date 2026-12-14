use fuzzy::StringMatch;
use fuzzy::StringMatchCandidate;
use gpui::Action;
use gpui::App;
use gpui::Global;
use gpui::SharedString;

/// How many commands the All scope lists below the files.
const MAX_COMMANDS_IN_ALL: usize = 5;
const MAX_RECENT_COMMANDS: usize = 5;

/// Action names of the commands run this session, most recent first.
#[derive(Default)]
struct RecentCommands(Vec<&'static str>);

impl Global for RecentCommands {}

pub(crate) struct Command {
    pub(crate) name: SharedString,
    pub(crate) action: Box<dyn Action>,
}

/// The actions available where the finder was opened, and those matching the query.
pub(crate) struct Commands {
    all: Vec<Command>,
    candidates: Vec<StringMatchCandidate>,
    recent_count: usize,
    query: String,
    pub(crate) matches: Vec<StringMatch>,
}

impl Commands {
    pub(crate) fn new(actions: Vec<Box<dyn Action>>, cx: &App) -> Self {
        Self::with_recents(actions, cx.try_global::<RecentCommands>().map_or(&[][..], |recents| &recents.0))
    }

    fn with_recents(actions: Vec<Box<dyn Action>>, recents: &[&'static str]) -> Self {
        let mut all = actions
            .into_iter()
            .map(|action| Command { name: SharedString::from(humanize_action_name(action.name())), action })
            .collect::<Vec<_>>();
        sort_commands(&mut all, recents);
        let recent_count = all.iter().take_while(|command| recents.contains(&command.action.name())).count();
        let candidates =
            all.iter().enumerate().map(|(ix, command)| StringMatchCandidate::new(ix, command.name.clone())).collect();
        let mut commands = Self { all, candidates, recent_count, query: String::new(), matches: Vec::new() };
        commands.rematch();
        commands
    }

    /// Returns whether the query changed; an unchanged one (a refresh after a file
    /// change) keeps the matches, so the rows and the selection on them stay put.
    pub(crate) fn update_matches(&mut self, query: &str) -> bool {
        let query = query.trim();
        if query == self.query {
            return false;
        }
        query.clone_into(&mut self.query);
        self.rematch();
        true
    }

    fn rematch(&mut self) {
        self.matches = fuzzy::match_strings(
            &self.candidates,
            &normalize_action_query(&self.query),
            fuzzy::Case::Smart,
            fuzzy::LengthPenalty::On,
            self.candidates.len(),
        );
    }

    pub(crate) const fn has_query(&self) -> bool {
        !self.query.is_empty()
    }

    /// Rows listed in the All scope: the best matches, or without a query the recently run commands.
    pub(crate) fn count_in_all(&self) -> usize {
        let count = if self.has_query() { self.matches.len() } else { self.recent_count };
        count.min(MAX_COMMANDS_IN_ALL)
    }

    pub(crate) fn get(&self, ix: usize) -> Option<(&Command, &StringMatch)> {
        let string_match = self.matches.get(ix)?;
        Some((self.all.get(string_match.candidate_id)?, string_match))
    }
}

pub(crate) fn record_recent_command(name: &'static str, cx: &mut App) {
    push_recent(&mut cx.default_global::<RecentCommands>().0, name);
}

fn push_recent(recents: &mut Vec<&'static str>, name: &'static str) {
    recents.retain(|recent| *recent != name);
    recents.insert(0, name);
    recents.truncate(MAX_RECENT_COMMANDS);
}

/// Recently run commands lead, most recent first; the rest are alphabetical by humanized name.
fn sort_commands(commands: &mut [Command], recents: &[&str]) {
    let recency =
        |command: &Command| recents.iter().position(|recent| *recent == command.action.name()).unwrap_or(usize::MAX);
    commands.sort_by(|a, b| recency(a).cmp(&recency(b)).then_with(|| a.name.cmp(&b.name)));
}

/// Underscores become spaces to match `humanize_action_name`'s candidates; dropping
/// extra whitespace and `::` lets both humanized and keymap-style names match.
fn normalize_action_query(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut last_char = None;

    for char in input.trim().chars() {
        let normalized_char = if char == '_' { ' ' } else { char };
        match (last_char, normalized_char) {
            (Some(':'), ':') => continue,
            (Some(last_char), c) if last_char.is_whitespace() && c.is_whitespace() => {
                continue;
            }
            _ => {
                last_char = Some(normalized_char);
            }
        }
        result.push(normalized_char);
    }

    result
}

fn humanize_action_name(name: &str) -> String {
    let chars = name.chars().collect::<Vec<_>>();
    let capacity = name.len() + chars.iter().filter(|c| c.is_uppercase()).count();
    let mut result = String::with_capacity(capacity);
    let mut index = 0;

    while index < chars.len() {
        let char = chars[index];
        if char == ':' {
            if result.ends_with(':') {
                result.push(' ');
            } else {
                result.push(':');
            }
            index += 1;
        } else if char == '_' {
            result.push(' ');
            index += 1;
        } else if char.is_uppercase() {
            let start = index;
            index += 1;
            while chars.get(index).is_some_and(|next_char| next_char.is_uppercase()) {
                index += 1;
            }

            let uppercase_run = &chars[start..index];
            if uppercase_run.len() == 1 {
                if !result.ends_with(' ') {
                    result.push(' ');
                }
                result.extend(char.to_lowercase());
                continue;
            }

            let split_before_last = chars.get(index).is_some_and(|next_char| next_char.is_lowercase());
            let acronym_end = if split_before_last { uppercase_run.len() - 1 } else { uppercase_run.len() };

            if acronym_end > 0 {
                if !result.ends_with(' ') {
                    result.push(' ');
                }
                result.extend(&uppercase_run[..acronym_end]);
            }

            if split_before_last {
                if !result.ends_with(' ') {
                    result.push(' ');
                }
                result.extend(uppercase_run[acronym_end].to_lowercase());
            }
        } else {
            result.push(char);
            index += 1;
        }
    }

    result
}

#[cfg(test)]
mod tests {
    use actions::finder::NextScope;
    use actions::finder::PreviousScope;
    use gpui::Action;

    use super::Command;
    use super::Commands;
    use super::MAX_RECENT_COMMANDS;
    use super::humanize_action_name;
    use super::normalize_action_query;
    use super::push_recent;
    use super::sort_commands;

    #[test]
    fn sort_commands_puts_recent_first_then_by_name() {
        let command = |name: &str, action: Box<dyn Action>| Command { name: name.to_owned().into(), action };
        let mut commands = vec![
            command("pane: split", Box::new(NextScope)),
            command("editor: copy", Box::new(actions::finder::ToggleFinder)),
            command("buffer search: deploy", Box::new(PreviousScope)),
        ];
        sort_commands(&mut commands, &[]);
        let names = |commands: &[Command]| commands.iter().map(|command| command.name.to_string()).collect::<Vec<_>>();
        assert_eq!(names(&commands), ["buffer search: deploy", "editor: copy", "pane: split"]);

        sort_commands(&mut commands, &["finder::NextScope"]);
        assert_eq!(names(&commands), ["pane: split", "buffer search: deploy", "editor: copy"]);
    }

    #[test]
    fn update_matches_reports_only_a_changed_query() {
        let actions: Vec<Box<dyn Action>> =
            vec![Box::new(NextScope), Box::new(PreviousScope), Box::new(actions::finder::ToggleFinder)];
        let mut commands = Commands::with_recents(actions, &["finder::PreviousScope"]);
        assert!(!commands.has_query());
        assert_eq!(commands.matches.len(), 3);
        assert_eq!(commands.count_in_all(), 1);
        assert_eq!(commands.get(0).unwrap().0.name, "finder: previous scope");

        assert!(!commands.update_matches("  "));
        assert!(commands.update_matches("next"));
        assert!(commands.has_query());
        assert_eq!(commands.count_in_all(), 1);
        assert_eq!(commands.get(0).unwrap().0.name, "finder: next scope");
        assert!(commands.get(1).is_none());

        assert!(!commands.update_matches(" next "));
        assert_eq!(commands.matches.len(), 1);
        assert!(commands.update_matches(""));
        assert_eq!(commands.matches.len(), 3);
    }

    #[test]
    fn push_recent_moves_to_front_and_caps() {
        let mut recents = vec!["a", "b"];
        push_recent(&mut recents, "b");
        assert_eq!(recents, ["b", "a"]);
        for name in ["c", "d", "e", "f"] {
            push_recent(&mut recents, name);
        }
        assert_eq!(recents.len(), MAX_RECENT_COMMANDS);
        assert_eq!(recents[0], "f");
        assert!(!recents.contains(&"a"));
    }

    #[test]
    fn normalize_action_query_matches_humanized_names() {
        assert_eq!(normalize_action_query("  editor::go_to   definition "), "editor:go to definition");
    }

    #[test]
    fn humanize_action_name_splits_words_and_acronyms() {
        assert_eq!(humanize_action_name("editor::GoToDefinition"), "editor: go to definition");
        assert_eq!(humanize_action_name("lsp::RestartLSPServer"), "lsp: restart LSP server");
        assert_eq!(humanize_action_name("git::OpenURL"), "git: open URL");
        assert_eq!(humanize_action_name("pane::split_right"), "pane: split right");
    }
}
