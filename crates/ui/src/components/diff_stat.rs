use gpui::App;
use gpui::ElementId;
use gpui::FluentBuilder as _;
use gpui::InteractiveElement as _;
use gpui::IntoElement;
use gpui::ParentElement as _;
use gpui::RenderOnce;
use gpui::StatefulInteractiveElement as _;
use gpui::Styled as _;
use gpui::Window;
use gpui_shared_string::SharedString;

use crate::Color;
use crate::Label;
use crate::LabelCommon as _;
use crate::LabelSize;
use crate::Tooltip;
use crate::h_flex;

#[derive(IntoElement)]
pub struct DiffStat {
    id: ElementId,
    added: usize,
    removed: usize,
    label_size: LabelSize,
    tooltip: Option<SharedString>,
}

impl DiffStat {
    pub fn new(id: impl Into<ElementId>, added: usize, removed: usize) -> Self {
        Self { id: id.into(), added, removed, label_size: LabelSize::Small, tooltip: None }
    }
}

fn format_number_with_commas(value: u128) -> String {
    let digits = value.to_string();
    let mut formatted = String::with_capacity(digits.len() + (digits.len() - 1) / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            formatted.push(',');
        }
        formatted.push(digit);
    }
    formatted
}

impl RenderOnce for DiffStat {
    fn render(self, _: &mut Window, _cx: &mut App) -> impl IntoElement {
        let tooltip = self.tooltip;
        let added = format_number_with_commas(self.added as u128);
        let removed = format_number_with_commas(self.removed as u128);

        h_flex()
            .id(self.id)
            .gap_1()
            .child(Label::new(format!("+\u{2009}{added}")).color(Color::VersionControlAdded).size(self.label_size))
            .child(
                Label::new(format!("\u{2012}\u{2009}{removed}"))
                    .color(Color::VersionControlDeleted)
                    .size(self.label_size),
            )
            .when_some(tooltip, |this, tooltip| this.tooltip(Tooltip::text(tooltip)))
    }
}
