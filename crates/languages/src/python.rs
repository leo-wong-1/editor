use std::iter;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::str;
use std::sync::Arc;

use async_trait::async_trait;
use exception::Exception;
use gpui::App;
use gpui::AsyncApp;
use gpui::SharedString;
use gpui::Task;
use language::ContextProvider;
use language::FoundRunnable;
use language::LspAdapter;
use language::LspAdapterDelegate;
use language::ManifestName;
use language::ManifestProvider;
use language::ManifestQuery;
use language::RunContext;
use language::Symbol;
use language::language_settings::Formatter;
use language::language_settings::LanguageServerFormatterSpecifier;
use language::language_settings::LanguageSettings;
use language::language_settings::WordsCompletionMode;
use lsp::LanguageServerBinary;
use lsp::LanguageServerName;
use lsp_types::CompletionItemKind;
use lsp_types::Uri;
use path::rel_path::RelPath;
use serde_json::Value;
use serde_json::json;
use task::SpawnInTerminal;

use crate::LanguageDef;
use crate::leading_word;
use crate::lines;

/// The project virtual environment, always `.venv` at the worktree root.
const VENV_DIR: &str = ".venv";

/// Directory inside a virtual environment that holds its executables.
const VENV_BIN_DIR: &str = "bin";

/// The project's `.venv`, then the shell `PATH`, then `uvx <tool>` (latest release from uv's
/// cache, downloaded on first use).
async fn python_tool_binary(
    delegate: &Arc<LspAdapterDelegate>,
    tool: &str,
    arguments: &[&str],
) -> Option<LanguageServerBinary> {
    let env = delegate.shell_env().await;
    let in_venv = delegate.worktree_root_path().join(VENV_DIR).join(VENV_BIN_DIR).join(tool);
    for candidate in [in_venv, PathBuf::from(tool)] {
        if let Some(path) = delegate.which(candidate.as_os_str()).await {
            return Some(LanguageServerBinary {
                path,
                env: Some(env),
                arguments: arguments.iter().map(Into::into).collect(),
            });
        }
    }

    let uvx = delegate.which("uvx".as_ref()).await?;
    Some(LanguageServerBinary {
        path: uvx,
        env: Some(env),
        arguments: iter::once(tool).chain(arguments.iter().copied()).map(Into::into).collect(),
    })
}

pub(crate) struct PyprojectTomlManifestProvider;

impl ManifestProvider for PyprojectTomlManifestProvider {
    fn name(&self) -> ManifestName {
        SharedString::new_static("pyproject.toml").into()
    }

    fn search(&self, ManifestQuery { path, depth, delegate }: ManifestQuery) -> Option<Arc<RelPath>> {
        let mut innermost_pyproject = None;
        let mut outermost_workspace_root = None;

        for path in path.ancestors().take(depth) {
            let pyproject_path = path.join(RelPath::from_unix_str("pyproject.toml").expect("valid relative path"));
            if delegate.exists(&pyproject_path, Some(false)) {
                if innermost_pyproject.is_none() {
                    innermost_pyproject = Some(Arc::from(path));
                }

                let lockfile_path = path.join(RelPath::from_unix_str("uv.lock").expect("valid relative path"));
                if delegate.exists(&lockfile_path, Some(false)) {
                    outermost_workspace_root = Some(Arc::from(path));
                }
            }
        }

        outermost_workspace_root.or(innermost_pyproject)
    }
}

fn label_for_python_symbol(symbol: &Symbol, language: &Arc<language::Language>) -> Option<language::CodeLabel> {
    let name = &symbol.name;
    let (text, filter_range, display_range) = match symbol.kind {
        language::SymbolKind::Method | language::SymbolKind::Function => {
            let text = format!("def {name}():\n");
            let filter_range = 4..4 + name.len();
            let display_range = 0..filter_range.end;
            (text, filter_range, display_range)
        }
        language::SymbolKind::Class => {
            let text = format!("class {name}:");
            let filter_range = 6..6 + name.len();
            let display_range = 0..filter_range.end;
            (text, filter_range, display_range)
        }
        language::SymbolKind::Constant => {
            let text = format!("{name} = 0");
            let filter_range = 0..name.len();
            let display_range = 0..filter_range.end;
            (text, filter_range, display_range)
        }
        // lint: expect(wildcard_match) only some variants matter here
        _ => return None,
    };
    Some(language::CodeLabel::new(
        text[display_range.clone()].to_string(),
        filter_range,
        language.highlight_text(text.as_str(), display_range).collect(),
    ))
}

/// Returns the highlight name for the given completion item kind, or `None` if the kind is not covered.
const fn highlight_name_for_completion(item_kind: CompletionItemKind) -> Option<&'static str> {
    match item_kind {
        CompletionItemKind::METHOD => Some("function.method.call"),
        CompletionItemKind::FUNCTION => Some("function.call"),
        CompletionItemKind::CLASS => Some("type"),
        CompletionItemKind::CONSTANT => Some("constant"),
        CompletionItemKind::VARIABLE => Some("variable"),
        _ => None,
    }
}

struct TyLspAdapter;

impl TyLspAdapter {
    const SERVER_NAME: LanguageServerName = LanguageServerName::new_static("ty");
}

#[async_trait(?Send)]
impl LspAdapter for TyLspAdapter {
    fn name(&self) -> LanguageServerName {
        Self::SERVER_NAME
    }

    async fn label_for_completion(
        &self,
        item: &lsp_types::CompletionItem,
        _: &Arc<language::Language>,
    ) -> Option<language::CodeLabel> {
        let label = &item.label;
        let label_len = label.len();
        let highlight_id = language::highlight_id_for_name(highlight_name_for_completion(item.kind?)?);

        let mut text = label.clone();
        if let Some(completion_details) = item.label_details.as_ref().and_then(|details| details.detail.as_ref()) {
            util::write_str!(&mut text, " {completion_details}");
        }

        Some(language::CodeLabel::filtered(
            text,
            label_len,
            item.filter_text.as_deref(),
            highlight_id.map(|id| (0..label_len, id)).into_iter().collect(),
        ))
    }

    async fn label_for_symbol(
        &self,
        symbol: &Symbol,
        language: &Arc<language::Language>,
    ) -> Option<language::CodeLabel> {
        label_for_python_symbol(symbol, language)
    }

    async fn workspace_configuration(
        self: Arc<Self>,
        _: &Arc<LspAdapterDelegate>,
        _: Option<Uri>,
        _: &mut AsyncApp,
    ) -> Result<Value, Exception> {
        Ok(json!({ "ty": {} }))
    }

    async fn check_if_user_installed(
        &self,
        delegate: &Arc<LspAdapterDelegate>,
        _: &AsyncApp,
    ) -> Option<LanguageServerBinary> {
        python_tool_binary(delegate, "ty", &["server"]).await
    }
}

struct RuffLspAdapter;

impl RuffLspAdapter {
    const SERVER_NAME: LanguageServerName = LanguageServerName::new_static("ruff");
}

#[async_trait(?Send)]
impl LspAdapter for RuffLspAdapter {
    fn name(&self) -> LanguageServerName {
        Self::SERVER_NAME
    }

    async fn check_if_user_installed(
        &self,
        delegate: &Arc<LspAdapterDelegate>,
        _: &AsyncApp,
    ) -> Option<LanguageServerBinary> {
        python_tool_binary(delegate, "ruff", &["server"]).await
    }
}

struct PythonContextProvider;

impl ContextProvider for PythonContextProvider {
    fn find_runnables(&self, source: &str) -> Vec<FoundRunnable> {
        python_runnables(source)
    }

    fn runnables(&self, cx: RunContext, _: &App) -> Task<Vec<SpawnInTerminal>> {
        Task::ready(python_tasks(&cx).into_iter().collect())
    }
}

/// Pytest functions and classes at the top level, the test methods right in
/// those classes, and the `if __name__ == "__main__"` block.
fn python_runnables(source: &str) -> Vec<FoundRunnable> {
    let mut found = Vec::new();
    // The test class being read, and the indent of its body once known.
    let mut class: Option<(&str, Option<usize>)> = None;
    for (offset, line) in lines(source) {
        let text = line.trim_start();
        let indent = line.len() - text.len();
        if text.is_empty() || text.starts_with('#') {
            continue;
        }
        let function = text.strip_prefix("async ").unwrap_or(text).strip_prefix("def ").map(leading_word);
        let at = |name: &str| offset + line.len() - text.len() + text.find(name).unwrap_or(0);
        if indent > 0 {
            let Some((class_name, body_indent)) = &mut class else {
                continue;
            };
            if *body_indent.get_or_insert(indent) == indent
                && let Some(name) = function.filter(|name| name.starts_with("test"))
            {
                found.push(
                    FoundRunnable::new(at(name), "python-pytest-method")
                        .capture("_pytest_class_name", class_name)
                        .capture("_pytest_method_name", name),
                );
            }
            continue;
        }
        // A decorator keeps what it decorates in the class it is in.
        if !text.starts_with('@') {
            class = None;
        }
        if let Some(name) = function.filter(|name| name.starts_with("test_")) {
            found.push(FoundRunnable::new(at(name), "python-pytest-method").capture("_pytest_method_name", name));
        } else if let Some(name) = text.strip_prefix("class ").map(leading_word).filter(|name| name.starts_with("Test"))
        {
            found.push(FoundRunnable::new(at(name), "python-pytest-class").capture("_pytest_class_name", name));
            class = Some((name, None));
        } else if let Some(condition) = text.strip_prefix("if __name__ ")
            && (condition.starts_with("==") || condition.starts_with("in"))
            && (condition.contains("\"__main__\"") || condition.contains("'__main__'"))
        {
            found.push(FoundRunnable::new(at("__name__"), "python-module-main-method"));
        }
    }
    found
}

/// Every Python task runs through `uv run python` from the worktree root, so uv picks
/// (and syncs) the project's `.venv`.
fn python_tasks(cx: &RunContext) -> Option<SpawnInTerminal> {
    let worktree_root = cx.worktree_root.as_ref()?;
    let relative_file = cx.file.strip_prefix(worktree_root).ok()?.to_str()?;
    let (label, args) = match cx.tag.as_ref() {
        "python-module-main-method" => {
            let module = python_module_name_from_relative_path(relative_file)?;
            (format!("run module '{}'", cx.file.display()), vec!["-m".to_owned(), module])
        }
        "python-pytest-class" | "python-pytest-method" => {
            let target =
                pytest_target(relative_file, cx.capture("_pytest_class_name"), cx.capture("_pytest_method_name"));
            (format!("pytest {target}"), vec!["-m".to_owned(), "pytest".to_owned(), format!("\"{target}\"")])
        }
        _ => return None,
    };
    let args = ["run".to_owned(), "python".to_owned()].into_iter().chain(args).collect();
    Some(SpawnInTerminal::new(label, "uv", args, Some(worktree_root.clone())))
}

fn pytest_target(file: &str, class_name: Option<&str>, method_name: Option<&str>) -> String {
    match (class_name, method_name) {
        (Some(class_name), Some(method_name)) => format!("{file}::{class_name}::{method_name}"),
        (Some(name), None) | (None, Some(name)) => format!("{file}::{name}"),
        (None, None) => file.to_owned(),
    }
}

fn python_module_name_from_relative_path(relative_path: &str) -> Option<String> {
    let rel_path = RelPath::new(relative_path.as_ref()).ok()?;
    let path_with_dots = rel_path.display().replace('/', ".");
    Some(path_with_dots.strip_suffix(".py").map(ToOwned::to_owned).unwrap_or(path_with_dots))
}

/// Settings for Python.
pub(crate) fn settings() -> LanguageSettings {
    LanguageSettings {
        tab_size: NonZeroU32::new(4).expect("non-zero"),
        hard_tabs: false,
        soft_wrap: false,
        preferred_line_length: 120,
        wrap_guides: vec![120],
        formatter: Formatter::LanguageServer(LanguageServerFormatterSpecifier::Specific { name: "ruff".into() }),
        code_actions_on_format: iter::once(("source.organizeImports.ruff".into(), true)).collect(),
        remove_trailing_whitespace_on_save: true,
        ensure_final_newline_on_save: true,
        lsp_document_symbols: true,
        use_on_type_format: true,
        auto_indent_on_paste: true,
        word_completions: WordsCompletionMode::Fallback,
    }
}

pub(crate) fn languages() -> Vec<LanguageDef> {
    vec![LanguageDef {
        adapters: vec![Arc::new(TyLspAdapter), Arc::new(RuffLspAdapter)],
        context: Some(Arc::new(PythonContextProvider)),
        manifest_name: Some(SharedString::new_static("pyproject.toml").into()),
        ..LanguageDef::new(include_str!("../config/python.toml"), settings())
    }]
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use language::RunContext;

    use super::pytest_target;
    use crate::python::python_tasks;
    use crate::tests::runnable_contexts;
    use crate::tests::task_line;

    #[test]
    fn pytest_target_joins_file_class_and_method() {
        assert_eq!(pytest_target("t.py", Some("A"), Some("b")), "t.py::A::b");
        assert_eq!(pytest_target("t.py", Some("A"), None), "t.py::A");
        assert_eq!(pytest_target("t.py", None, Some("b")), "t.py::b");
        assert_eq!(pytest_target("t.py", None, None), "t.py");
    }

    #[test]
    fn python_tasks_run_through_uv_from_the_worktree_root() {
        let cx = RunContext {
            tag: "python-pytest-method".into(),
            captures: rustc_hash::FxHashMap::from_iter([("_pytest_method_name".to_owned(), "test_it".to_owned())]),
            file: PathBuf::from("/w/pkg/test_a.py"),
            worktree_root: Some(PathBuf::from("/w")),
            ..RunContext::default()
        };
        let task = python_tasks(&cx).unwrap();
        assert_eq!(task.full_label, "pytest pkg/test_a.py::test_it");
        assert_eq!(task.command_label, "uv run python -m pytest \"pkg/test_a.py::test_it\"");
        assert_eq!(task.cwd, Some(PathBuf::from("/w")));

        let task = python_tasks(&RunContext { tag: "python-module-main-method".into(), ..cx.clone() }).unwrap();
        assert_eq!(task.command_label, "uv run python -m pkg.test_a");

        assert!(python_tasks(&RunContext { worktree_root: None, ..cx.clone() }).is_none());
        assert!(python_tasks(&RunContext { tag: "other".into(), ..cx }).is_none());
    }

    #[test]
    fn python_runnables_find_tests_classes_methods_and_main() {
        let source = concat!(
            "@fixture\ndef test_a():\n    def test_inner(): pass\n",
            "def helper(): pass\n",
            "class TestC:\n    @mark\n    async def test_m(self):\n        def test_deep(): pass\n    def other(self): pass\n",
            "class Plain:\n    def test_no(self): pass\n",
            "if __name__ == '__main__':\n    main()\n",
        );
        let found = super::python_runnables(source)
            .into_iter()
            .map(|found| {
                let name = super::leading_word(&source[found.offset..]).to_owned();
                (name, found.tags[0].0.to_string(), found.captures.get("_pytest_class_name").cloned())
            })
            .collect::<Vec<_>>();
        let expected = [
            ("test_a", "python-pytest-method", None),
            ("TestC", "python-pytest-class", Some("TestC")),
            ("test_m", "python-pytest-method", Some("TestC")),
            ("__name__", "python-module-main-method", None),
        ];
        assert_eq!(
            found,
            expected.map(|(name, tag, class)| (name.to_owned(), tag.to_owned(), class.map(str::to_owned)))
        );
    }

    const TEST_CALC_PY: &str = r#"def test_add():
    assert 1 + 1 == 2


class TestCalc:
    def test_sub(self):
        assert 2 - 1 == 1


if __name__ == "__main__":
    test_add()
"#;

    #[test]
    fn python_offers_pytest_targets_and_module_main_from_the_worktree_root() {
        let contexts = runnable_contexts(super::python_runnables, "python/test_calc.py", TEST_CALC_PY);
        let mut tasks =
            contexts.iter().filter_map(|(row, cx)| Some(task_line(*row, &python_tasks(cx)?))).collect::<Vec<_>>();
        tasks.sort();
        assert_eq!(
            tasks,
            [
                "0: uv run python -m pytest \"python/test_calc.py::test_add\" (.)",
                "4: uv run python -m pytest \"python/test_calc.py::TestCalc\" (.)",
                "5: uv run python -m pytest \"python/test_calc.py::TestCalc::test_sub\" (.)",
                "9: uv run python -m python.test_calc (.)",
            ]
        );
    }
}
