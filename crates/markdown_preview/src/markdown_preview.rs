use gpui::App;

use crate::markdown_preview_view::MarkdownPreviewView;

mod markdown_preview_style;
pub mod markdown_preview_view;
mod mermaid_diagrams;
mod preview_provider;

pub fn init(cx: &mut App) {
    workspace::register_serializable_item::<MarkdownPreviewView>(cx);
    cx.set_global(preview_provider::PROVIDER);
}
