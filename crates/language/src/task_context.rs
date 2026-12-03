use std::path::PathBuf;

use gpui::App;
use gpui::Task;
use gpui_shared_string::SharedString;
use lsp::LanguageServerName;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use task::RunnableTag;
use task::SpawnInTerminal;

/// Something in a buffer that can be run, as its language found it in the text.
#[derive(Clone, Debug, Default)]
pub struct FoundRunnable {
    /// Where the run icon goes.
    pub offset: usize,
    /// What kinds of runnable it is; each tag builds its own tasks.
    pub tags: SmallVec<[RunnableTag; 1]>,
    /// Text the task builder needs, by name (a test's name, a script).
    pub captures: FxHashMap<String, String>,
    /// The name of the function the runnable is or is in.
    pub symbol: Option<String>,
}

impl FoundRunnable {
    pub fn new(offset: usize, tag: &'static str) -> Self {
        Self { offset, tags: smallvec::smallvec![RunnableTag(tag.into())], ..Self::default() }
    }

    pub fn capture(mut self, name: &str, text: &str) -> Self {
        self.captures.insert(name.to_owned(), text.to_owned());
        self
    }

    pub fn symbol(mut self, symbol: &str) -> Self {
        self.symbol = Some(symbol.to_owned());
        self
    }
}

/// Where a runnable is, for its language to build the tasks it offers.
#[derive(Clone, Debug, Default)]
pub struct RunContext {
    /// The runnable's tag.
    pub tag: SharedString,
    /// The runnable's captures.
    pub captures: FxHashMap<String, String>,
    /// Absolute path of the buffer's file.
    pub file: PathBuf,
    /// Root of the file's worktree; `None` for a single-file worktree.
    pub worktree_root: Option<PathBuf>,
    /// The name of the function the runnable is or is in.
    pub symbol: Option<String>,
}

impl RunContext {
    pub fn capture(&self, name: &str) -> Option<&str> {
        self.captures.get(name).map(String::as_str)
    }

    /// The directory containing the file.
    pub fn dir(&self) -> Option<PathBuf> {
        self.file.parent().map(PathBuf::from)
    }
}

/// What a language contributes to the gutter run icon.
pub trait ContextProvider: Send + Sync {
    /// Whether a file of this name can have runnables: asked before the
    /// buffer's text is copied for `find_runnables`.
    fn scans_file(&self, _file_name: &str) -> bool {
        true
    }

    /// The runnables in `source`, a whole buffer of this language, in order.
    fn find_runnables(&self, _source: &str) -> Vec<FoundRunnable> {
        Vec::new()
    }

    /// The tasks for a runnable `find_runnables` found, built when its run icon is clicked.
    /// The first one is what a left click launches.
    fn runnables(&self, _: RunContext, _: &App) -> Task<Vec<SpawnInTerminal>> {
        Task::ready(Vec::new())
    }

    /// A language server name, that can return tasks using LSP (ext) for this language.
    fn lsp_task_source(&self) -> Option<LanguageServerName> {
        None
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::FoundRunnable;
    use super::RunContext;

    #[test]
    fn found_runnable_builds_with_captures_and_symbol() {
        let found = FoundRunnable::new(3, "go-test").capture("name", "x").symbol("TestX");
        assert_eq!(found.offset, 3);
        assert_eq!(found.tags[0].0.as_ref(), "go-test");
        assert_eq!(found.captures["name"], "x");
        assert_eq!(found.symbol.as_deref(), Some("TestX"));
    }

    #[test]
    fn run_context_reads_captures_and_dir() {
        let cx = RunContext {
            captures: rustc_hash::FxHashMap::from_iter([("_test_name".to_owned(), "it_works".to_owned())]),
            file: PathBuf::from("/a/b/c.rs"),
            ..RunContext::default()
        };
        assert_eq!(cx.capture("_test_name"), Some("it_works"));
        assert_eq!(cx.capture("missing"), None);
        assert_eq!(cx.dir(), Some(PathBuf::from("/a/b")));
    }
}
