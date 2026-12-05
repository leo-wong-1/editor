//! Inlays: non-buffer text attached to an [`Anchor`] (LSP hints, document colors), applied to the
//! display map through [`InlaySplice`].

/// Logic, related to managing LSP inlay hint inlays.
pub(crate) mod inlay_hints;

use gpui::Context;
use gpui::HighlightStyle;
use project::InlayId;

use crate::Editor;
use crate::HighlightKey;
use crate::display_map::Inlay;
use crate::display_map::InlayHighlight;

/// Splices are built from, but never displayed straight out of, the cache to avoid races with LSP
/// updates; they include hints ready for later scrolling, to avoid flicker.
#[derive(Debug, Default)]
pub(crate) struct InlaySplice {
    pub(crate) to_remove: Vec<InlayId>,
    pub(crate) to_insert: Vec<Inlay>,
}

impl InlaySplice {
    pub(crate) const fn is_empty(&self) -> bool {
        self.to_remove.is_empty() && self.to_insert.is_empty()
    }
}

impl Editor {
    /// Modify which hints are displayed in the editor.
    pub(crate) fn splice_inlays(&mut self, to_remove: &[InlayId], to_insert: Vec<Inlay>, cx: &mut Context<Self>) {
        if let Some(inlay_hints) = &mut self.inlay_hints {
            for id_to_remove in to_remove {
                inlay_hints.remove_inlay(id_to_remove);
            }
            inlay_hints.remove_pending_text_edit(|target| {
                to_remove.contains(&target.hint_id) && !to_insert.iter().any(|inlay| inlay.id == target.hint_id)
            });
        }
        self.display_map.update(cx, |display_map, cx| {
            display_map.splice_inlays(to_remove, to_insert, cx);
        });
        cx.notify();
    }

    pub(crate) fn highlight_inlays(
        &self,
        key: HighlightKey,
        highlights: Vec<InlayHighlight>,
        style: HighlightStyle,
        cx: &mut Context<Self>,
    ) {
        self.display_map.update(cx, |map, _| map.highlight_inlays(key, highlights, style));
        cx.notify();
    }
}
