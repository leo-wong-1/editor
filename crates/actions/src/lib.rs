use gpui::ActionData;
use gpui::App;

pub mod activity_indicator;
pub mod branch_picker;
pub mod buffer_search;
pub mod diagnostics;
pub mod ed;
pub mod editor;
pub mod finder;
pub mod git;
pub mod git_graph;
pub mod git_panel;
pub mod git_picker;
pub mod go_to_line;
pub mod image_viewer;
pub mod language_selector;
pub mod lsp_tool;
pub mod markdown;
pub mod menu;
pub mod mode;
pub mod outline_panel;
pub mod pane;
pub mod picker;
pub mod preview;
pub mod project_panel;
pub mod project_search;
pub mod projects;
pub mod recent_projects;
pub mod rust;
pub mod search;
pub mod stash_picker;
pub mod terminal;
pub mod terminal_panel;
pub mod text_finder;
pub mod title_bar;
pub mod toast;
pub mod workspace;
pub mod worktree_picker;

const LISTS: &[&[ActionData]] = &[
    activity_indicator::ACTIONS,
    branch_picker::ACTIONS,
    buffer_search::ACTIONS,
    diagnostics::ACTIONS,
    ed::ACTIONS,
    editor::ACTIONS,
    finder::ACTIONS,
    git::ACTIONS,
    git_graph::ACTIONS,
    git_panel::ACTIONS,
    git_picker::ACTIONS,
    go_to_line::ACTIONS,
    image_viewer::ACTIONS,
    language_selector::ACTIONS,
    lsp_tool::ACTIONS,
    markdown::ACTIONS,
    menu::ACTIONS,
    mode::ACTIONS,
    outline_panel::ACTIONS,
    pane::ACTIONS,
    picker::ACTIONS,
    preview::ACTIONS,
    project_panel::ACTIONS,
    project_search::ACTIONS,
    projects::ACTIONS,
    recent_projects::ACTIONS,
    rust::ACTIONS,
    search::ACTIONS,
    stash_picker::ACTIONS,
    terminal::ACTIONS,
    terminal_panel::ACTIONS,
    text_finder::ACTIONS,
    title_bar::ACTIONS,
    toast::ACTIONS,
    workspace::ACTIONS,
    worktree_picker::ACTIONS,
];

/// Makes every app action known by name; call once, before the first window opens.
pub fn register(cx: &mut App) {
    for list in LISTS {
        cx.register_actions(list);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::LISTS;

    #[test]
    fn names_are_unique_across_modules() {
        let mut seen = HashSet::new();
        for action in LISTS.iter().copied().flatten() {
            assert!(seen.insert(action.name), "{} is declared twice", action.name);
        }
    }

    #[test]
    fn every_module_declares_one_namespace() {
        for list in LISTS {
            let namespaces: HashSet<_> = list.iter().map(|action| action.name.split("::").next()).collect();
            assert_eq!(namespaces.len(), 1, "{namespaces:?}");
        }
    }

    #[test]
    fn unit_actions_build_and_input_actions_do_not() {
        let build = |name: &str| {
            let action = LISTS.iter().copied().flatten().find(|action| action.name == name).expect(name);
            action.build.map(|build| build().name())
        };
        assert_eq!(build("pane::CloseActiveItem"), Some("pane::CloseActiveItem"));
        assert_eq!(build("ed::Quit"), Some("ed::Quit"));
        assert_eq!(build("pane::ActivateItem"), None);
        assert!(LISTS.iter().copied().flatten().all(|action| action.name != "search::NewSearchInDirectory"));
    }
}
