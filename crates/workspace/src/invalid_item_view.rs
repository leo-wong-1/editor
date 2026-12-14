use std::path::Path;
use std::sync::Arc;

use actions::workspace::OpenWithSystem;
use exception::Exception;
use gpui::App;
use gpui::Context;
use gpui::EventEmitter;
use gpui::FocusHandle;
use gpui::Focusable;
use gpui::InteractiveElement as _;
use gpui::ParentElement as _;
use gpui::Render;
use gpui::SharedString;
use gpui::Styled as _;
use gpui::Window;
use ui::Button;
use ui::ButtonCommon as _;
use ui::ButtonStyle;
use ui::Clickable as _;
use ui::KeyBinding;
use ui::Label;
use ui::LabelCommon as _;
use ui::LabelSize;
use ui::h_flex;
use ui::v_flex;

// lint: expect(module_cycle)
use crate::Item;

/// A view to display when a certain buffer/image/other item fails to open.
#[derive(Debug)]
pub struct InvalidItemView {
    /// Which path was attempted to open.
    pub(crate) abs_path: Arc<Path>,
    /// An error message, happened when opening the item.
    pub(crate) error: SharedString,
    focus_handle: FocusHandle,
}

impl InvalidItemView {
    pub fn new(abs_path: &Path, e: &Exception, _: &mut Window, cx: &mut App) -> Self {
        let mut root_cause = e;
        while let Some(source) = &root_cause.source {
            root_cause = source;
        }
        Self {
            abs_path: Arc::from(abs_path),
            error: root_cause.message.clone().into(),
            focus_handle: cx.focus_handle(),
        }
    }
}

// lint: expect(module_cycle)
impl Item for InvalidItemView {
    type Event = ();

    fn tab_content_text(&self, mut detail: usize, _: &App) -> SharedString {
        // Ensure we always render at least the filename.
        detail += 1;

        let path = self.abs_path.as_ref();

        let mut prefix = path;
        while detail > 0 {
            if let Some(parent) = prefix.parent() {
                prefix = parent;
                detail -= 1;
            } else {
                break;
            }
        }

        let path = if detail > 0 { path } else { path.strip_prefix(prefix).unwrap_or(path) };

        SharedString::new(path.to_string_lossy())
    }
}

impl EventEmitter<()> for InvalidItemView {}

impl Focusable for InvalidItemView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for InvalidItemView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let abs_path = Arc::clone(&self.abs_path);
        v_flex()
            .size_full()
            .track_focus(&self.focus_handle(cx))
            .flex_none()
            .justify_center()
            .overflow_hidden()
            .key_context("InvalidItem")
            .child(
                h_flex().size_full().justify_center().child(
                    v_flex()
                        .justify_center()
                        .gap_2()
                        .child(h_flex().justify_center().child("Could not open file"))
                        .child(h_flex().justify_center().child(Label::new(self.error.clone()).size(LabelSize::Small)))
                        .child(
                            h_flex().justify_center().child(
                                Button::new("open-with-system", "Open in Default App")
                                    .on_click(move |_, _, cx| {
                                        cx.open_with_system(&abs_path);
                                    })
                                    .style(ButtonStyle::Outlined)
                                    .key_binding(KeyBinding::for_action(&OpenWithSystem, cx)),
                            ),
                        ),
                ),
            )
    }
}
