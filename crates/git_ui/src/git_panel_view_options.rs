use gpui::App;
use gpui::Global;

/// How the git panel and the project diff list changed files. Session-wide and
/// not persisted: every window starts with the tree view. The flat view is
/// always sorted by path.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct GitPanelViewOptions {
    pub(crate) tree_view: bool,
}

impl Default for GitPanelViewOptions {
    fn default() -> Self {
        Self { tree_view: true }
    }
}

impl Global for GitPanelViewOptions {}

impl GitPanelViewOptions {
    pub(crate) fn get(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }

    /// Applies `update` and notifies observers only when the options changed.
    pub(crate) fn update(cx: &mut App, update: impl FnOnce(&mut Self)) {
        let current = Self::get(cx);
        let mut options = current;
        update(&mut options);
        if options != current {
            cx.set_global(options);
        }
    }
}

#[cfg(test)]
mod tests {

    use super::GitPanelViewOptions;

    #[test]
    fn default_is_tree() {
        assert_eq!(GitPanelViewOptions::default(), GitPanelViewOptions { tree_view: true });
    }
}
