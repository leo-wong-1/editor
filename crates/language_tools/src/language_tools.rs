use gpui::App;
use workspace::WorkspaceActions;

pub mod lsp_button;
pub mod lsp_log_view;

pub fn init(workspace_actions: &mut WorkspaceActions, cx: &mut App) {
    lsp_log_view::init(cx);
    lsp_button::init(workspace_actions);
}
