use gpui::App;
use gpui::ClickEvent;
use gpui::FluentBuilder as _;
use gpui::FocusHandle;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::RenderOnce;
use gpui::Styled as _;
use gpui::Window;
use gpui::div;
use gpui_shared_string::SharedString;

use crate::Button;
use crate::Color;
use crate::KeyBinding;
use crate::Label;
use crate::LabelCommon as _;
use crate::LabelSize;
use crate::traits::clickable::Clickable as _;
use crate::traits::fixed::FixedWidth as _;
use crate::v_flex;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

#[derive(IntoElement)]
pub struct ProjectEmptyState {
    label: SharedString,
    focus_handle: FocusHandle,
    open_project_key_binding: KeyBinding,
    on_open_project: Option<ClickHandler>,
}

impl ProjectEmptyState {
    pub fn new(
        label: impl Into<SharedString>,
        focus_handle: FocusHandle,
        open_project_key_binding: KeyBinding,
    ) -> Self {
        Self { label: label.into(), focus_handle, open_project_key_binding, on_open_project: None }
    }

    pub fn on_open_project(mut self, handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_open_project = Some(Box::new(handler));
        self
    }
}

impl RenderOnce for ProjectEmptyState {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let id = format!("empty-state-{}", self.label);
        let label = format!("Open a project to use the {}", self.label);

        v_flex().id(id).p_4().size_full().items_center().justify_center().track_focus(&self.focus_handle).child(
            v_flex()
                .w_48()
                .max_w_full()
                .gap_1()
                .child(div().text_center().mb_2().child(Label::new(label).size(LabelSize::Small).color(Color::Muted)))
                .child(
                    Button::new("open_project", "Open Project")
                        .full_width()
                        .key_binding(self.open_project_key_binding)
                        .when_some(self.on_open_project, |button, handler| button.on_click(handler)),
                ),
        )
    }
}
