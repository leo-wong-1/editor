use actions::buffer_search;
use actions::ed::Quit;
use gpui::App;
use gpui::Menu;
use gpui::MenuItem;
use gpui::OsAction;

pub(super) fn app_menus(_cx: &mut App) -> Vec<Menu> {
    let mut view_items = vec![
        MenuItem::action("Zoom In", actions::ed::IncreaseBufferFontSize),
        MenuItem::action("Zoom Out", actions::ed::DecreaseBufferFontSize),
        MenuItem::action("Reset Zoom", actions::ed::ResetBufferFontSize),
        MenuItem::action("Reset All Zoom", actions::ed::ResetAllZoom),
        MenuItem::separator(),
        MenuItem::action("Cycle Left Dock", actions::workspace::CycleLeftDock),
        MenuItem::action("Cycle Right Dock", actions::workspace::CycleRightDock),
        MenuItem::action("Toggle Bottom Dock", actions::workspace::ToggleBottomDock),
        MenuItem::submenu(Menu {
            name: "Editor Layout".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Split Up", actions::pane::SplitUp),
                MenuItem::action("Split Down", actions::pane::SplitDown),
                MenuItem::action("Split Left", actions::pane::SplitLeft),
                MenuItem::action("Split Right", actions::pane::SplitRight),
            ],
        }),
        MenuItem::separator(),
        MenuItem::action("Fold All", actions::editor::FoldAll),
        MenuItem::action("Unfold All", actions::editor::UnfoldAll),
        MenuItem::separator(),
        MenuItem::action("Project Panel", actions::project_panel::ToggleFocus),
        MenuItem::action("Outline Panel", actions::outline_panel::ToggleFocus),
        MenuItem::action("Terminal Panel", actions::terminal_panel::Toggle),
    ];

    view_items.extend([
        MenuItem::action("Git Panel", actions::git_panel::ToggleFocus),
        MenuItem::separator(),
        MenuItem::action("Diagnostics", actions::diagnostics::Deploy),
        MenuItem::separator(),
    ]);

    vec![
        Menu {
            name: "ed".into(),
            disabled: false,
            items: vec![
                MenuItem::action("About ed", actions::ed::About),
                MenuItem::separator(),
                MenuItem::os_submenu("Services", gpui::SystemMenuType::Services),
                MenuItem::separator(),
                MenuItem::action("Hide ed", super::Hide),
                MenuItem::action("Hide Others", super::HideOthers),
                MenuItem::action("Show All", super::ShowAll),
                MenuItem::separator(),
                MenuItem::action("Quit ed", Quit),
            ],
        },
        Menu {
            name: "File".into(),
            disabled: false,
            items: vec![
                MenuItem::action("New", actions::workspace::NewFile),
                MenuItem::action("New Window", actions::workspace::NewWindow),
                MenuItem::separator(),
                MenuItem::action("Open…", actions::workspace::Open::default()),
                MenuItem::action("Open Recent…", actions::projects::OpenRecent),
                MenuItem::separator(),
                MenuItem::action("Add Folder to Project…", actions::workspace::AddFolderToProject),
                MenuItem::separator(),
                MenuItem::action("Save", actions::workspace::Save { intent: None }),
                MenuItem::action("Save As…", actions::workspace::SaveAs),
                MenuItem::action("Save All", actions::workspace::SaveAll { intent: None }),
                MenuItem::separator(),
                MenuItem::action(
                    "Close Editor",
                    actions::pane::CloseActiveItem { save_intent: None, close_pinned: true },
                ),
                MenuItem::action("Close Project", actions::workspace::CloseProject),
                MenuItem::action("Close Window", actions::workspace::CloseWindow),
            ],
        },
        Menu {
            name: "Edit".into(),
            disabled: false,
            items: vec![
                MenuItem::os_action("Undo", actions::editor::Undo, OsAction::Undo),
                MenuItem::os_action("Redo", actions::editor::Redo, OsAction::Redo),
                MenuItem::separator(),
                MenuItem::os_action("Cut", actions::editor::Cut, OsAction::Cut),
                MenuItem::os_action("Copy", actions::editor::Copy, OsAction::Copy),
                MenuItem::os_action("Paste", actions::editor::Paste, OsAction::Paste),
                MenuItem::separator(),
                MenuItem::action("Find", buffer_search::Deploy::find()),
                MenuItem::action("Find in Project", actions::pane::DeploySearch::default()),
                MenuItem::separator(),
                MenuItem::action("Toggle Line Comment", actions::editor::ToggleComments::default()),
            ],
        },
        Menu {
            name: "Selection".into(),
            disabled: false,
            items: vec![
                MenuItem::os_action("Select All", actions::editor::SelectAll, OsAction::SelectAll),
                MenuItem::action("Expand Selection", actions::editor::SelectLargerSyntaxNode),
                MenuItem::action("Shrink Selection", actions::editor::SelectSmallerSyntaxNode),
                MenuItem::separator(),
                MenuItem::action("Add Cursor Above", actions::editor::AddSelectionAbove { skip_soft_wrap: true }),
                MenuItem::action("Add Cursor Below", actions::editor::AddSelectionBelow { skip_soft_wrap: true }),
                MenuItem::action("Select Next Occurrence", actions::editor::SelectNext { replace_newest: false }),
                MenuItem::action(
                    "Select Previous Occurrence",
                    actions::editor::SelectPrevious { replace_newest: false },
                ),
                MenuItem::action("Select All Occurrences", actions::editor::SelectAllMatches),
                MenuItem::separator(),
                MenuItem::action("Move Line Up", actions::editor::MoveLineUp),
                MenuItem::action("Move Line Down", actions::editor::MoveLineDown),
                MenuItem::action("Duplicate Selection", actions::editor::DuplicateLineDown),
            ],
        },
        Menu { name: "View".into(), disabled: false, items: view_items },
        Menu {
            name: "Go".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Back", actions::workspace::GoBack),
                MenuItem::action("Forward", actions::workspace::GoForward),
                MenuItem::separator(),
                MenuItem::action("Open Finder...", actions::finder::ToggleFinder),
                MenuItem::action("Go to Line/Column...", actions::go_to_line::ToggleGoToLine),
                MenuItem::separator(),
                MenuItem::action("Go to Definition", actions::editor::GoToDefinition),
                MenuItem::action("Go to Type Definition", actions::editor::GoToTypeDefinition),
                MenuItem::action("Find All References", actions::editor::FindAllReferences),
                MenuItem::separator(),
                MenuItem::action("Next Problem", actions::editor::GoToDiagnostic),
                MenuItem::action("Previous Problem", actions::editor::GoToPreviousDiagnostic),
            ],
        },
        Menu {
            name: "Window".into(),
            disabled: false,
            items: vec![
                MenuItem::action("Minimize", super::Minimize),
                MenuItem::action("Zoom", super::Zoom),
                MenuItem::separator(),
            ],
        },
    ]
}
