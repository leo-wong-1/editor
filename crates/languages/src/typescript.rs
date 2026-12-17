use std::num::NonZeroU32;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::LazyLock;
use std::time::SystemTime;

use exception::Exception;
use exception::exception;
use fs::Fs;
use futures::future::join_all;
use gpui::App;
use gpui::AppContext as _;
use gpui::Task;
use language::ContextProvider;
use language::FoundRunnable;
use language::LspAdapter;
use language::RunContext;
use language::language_settings::Formatter;
use language::language_settings::LanguageSettings;
use language::language_settings::WordsCompletionMode;
use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use task::SpawnInTerminal;

use crate::LanguageDef;
use crate::PackageJson;
use crate::lines;
use crate::package_json::PackageJsonData;
use crate::tsgo::TsgoLspAdapter;

struct TypeScriptContextProvider {
    fs: Arc<Fs>,
    last_package_json: PackageJsonContents,
}

#[derive(Clone, Debug, Default)]
struct PackageJsonContents(Arc<RwLock<FxHashMap<PathBuf, PackageJson>>>);

impl PackageJsonContents {
    /// The cached data for `path`, unless the file changed since it was read.
    fn get(&self, path: &Path, mtime: SystemTime) -> Option<PackageJsonData> {
        self.0
            .read()
            .get(path)
            .filter(|package_json| package_json.mtime == mtime)
            .map(|package_json| package_json.data.clone())
    }

    fn insert(&self, path: PathBuf, mtime: SystemTime, data: PackageJsonData) {
        self.0.write().insert(path, PackageJson { mtime, data });
    }
}

/// `js-test`: one task per test runner the nearest `package.json` files depend on.
fn js_test_tasks(cx: &RunContext, data: &PackageJsonData, runner: &str) -> Vec<SpawnInTerminal> {
    let file = cx.file.to_string_lossy().into_owned();
    let cwd = |path: &Option<Arc<Path>>| path.as_ref().and_then(|path| path.parent()).map(Path::to_path_buf);
    let exec = |args: &[&str], extra: Vec<String>| {
        ["exec", "--"].iter().chain(args).map(|arg| (*arg).to_owned()).chain(extra).collect::<Vec<_>>()
    };
    let mut tasks = Vec::new();
    if let Some(symbol) = cx.symbol.as_deref() {
        let pattern = format!("\"{}\"", replace_test_name_parameters(symbol));
        if let Some(cwd) = cwd(&data.jest_package_path) {
            let args = exec(&["jest", "--runInBand", "--testNamePattern"], vec![pattern.clone(), file.clone()]);
            tasks.push(SpawnInTerminal::new(format!("jest test {symbol}"), runner, args, Some(cwd)));
        }
        if let Some(cwd) = cwd(&data.vitest_package_path) {
            let args = exec(
                &["vitest", "run", "--no-file-parallelism", "--testNamePattern"],
                vec![pattern.clone(), file.clone()],
            );
            tasks.push(SpawnInTerminal::new(format!("vitest test {symbol}"), runner, args, Some(cwd)));
        }
        if let Some(cwd) = cwd(&data.mocha_package_path) {
            let args = exec(&["mocha", "--grep"], vec![format!("\"{symbol}\""), file.clone()]);
            tasks.push(SpawnInTerminal::new(format!("mocha test {symbol}"), runner, args, Some(cwd)));
        }
        if let Some(cwd) = cwd(&data.jasmine_package_path) {
            let args = exec(&["jasmine"], vec![format!("--filter={symbol}"), file.clone()]);
            tasks.push(SpawnInTerminal::new(format!("jasmine test {symbol}"), runner, args, Some(cwd)));
        }
        if let Some(cwd) = cwd(&data.bun_package_path) {
            let args = vec!["test".to_owned(), "--test-name-pattern".to_owned(), pattern, file.clone()];
            tasks.push(SpawnInTerminal::new(format!("bun test {symbol}"), "bun", args, Some(cwd)));
        }
    }
    if let Some(cwd) = cwd(&data.node_package_path) {
        let args = vec!["--test".to_owned(), file.clone()];
        tasks.push(SpawnInTerminal::new("node file test", "node", args, Some(cwd.clone())));
        if let Some(symbol) = cx.symbol.as_deref() {
            let args = vec!["--test".to_owned(), "--test-name-pattern".to_owned(), format!("\"{symbol}\""), file];
            tasks.push(SpawnInTerminal::new(format!("node test {symbol}"), "node", args, Some(cwd)));
        }
    }
    tasks
}

impl TypeScriptContextProvider {
    fn new(fs: Arc<Fs>) -> Self {
        Self { fs, last_package_json: PackageJsonContents::default() }
    }

    /// `package.json` data merged from the file's folder up to the worktree root; the nearest wins.
    fn combined_package_json_data(
        &self,
        fs: &Arc<Fs>,
        file: &Path,
        worktree_root: &Path,
        cx: &App,
    ) -> Task<PackageJsonData> {
        let new_json_data = file
            .ancestors()
            .skip(1)
            .take_while(|dir| dir.starts_with(worktree_root))
            .map(|dir| self.package_json_data(dir, self.last_package_json.clone(), Arc::clone(fs), cx))
            .collect::<Vec<_>>();

        cx.background_spawn(async move {
            let mut package_json_data = PackageJsonData::default();
            for new_data in join_all(new_json_data).await.into_iter().flatten() {
                package_json_data.merge(new_data);
            }
            package_json_data
        })
    }

    fn package_json_data(
        &self,
        directory_path: &Path,
        existing_package_json: PackageJsonContents,
        fs: Arc<Fs>,
        cx: &App,
    ) -> Task<Result<PackageJsonData, Exception>> {
        let package_json_path = directory_path.join("package.json");
        let metadata_check_fs = Arc::clone(&fs);
        cx.background_spawn(async move {
            let metadata = metadata_check_fs
                .metadata(&package_json_path)
                .await
                .map_err(|error| exception!(source = error, "getting metadata for {package_json_path:?}"))?
                .ok_or_else(|| exception!("missing FS metadata for {package_json_path:?}"))?;
            let mtime = metadata.mtime.timestamp_for_user();
            if let Some(existing_data) = existing_package_json.get(&package_json_path, mtime) {
                Ok(existing_data)
            } else {
                let package_json_string = fs
                    .load(&package_json_path)
                    .await
                    .map_err(|error| exception!(source = error, "loading package.json from {package_json_path:?}"))?;
                let package_json: FxHashMap<String, serde_json::Value> = serde_json::from_str(&package_json_string)
                    .map_err(|error| exception!(source = error, "parsing package.json from {package_json_path:?}"))?;
                let new_data = PackageJsonData::new(&package_json_path, &package_json);
                existing_package_json.insert(package_json_path, mtime, new_data.clone());
                Ok(new_data)
            }
        })
    }
}

async fn detect_package_manager(
    worktree_root: PathBuf,
    fs: Arc<Fs>,
    package_json_data: Option<PackageJsonData>,
) -> &'static str {
    if let Some(package_json_data) = package_json_data
        && let Some(package_manager) = package_json_data.package_manager
    {
        return package_manager;
    }
    if fs.is_file(&worktree_root.join("pnpm-lock.yaml")).await {
        return "pnpm";
    }
    if fs.is_file(&worktree_root.join("yarn.lock")).await {
        return "yarn";
    }
    "npm"
}

/// `it`/`test`/`describe`/`context`/`suite`/`Deno.test` calls with modifiers, whose first
/// argument, a string or name, is the runnable's symbol.
fn js_test_runnables(source: &str) -> Vec<FoundRunnable> {
    static TEST: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r#"(?:^|[^\w.$])(?:(?:it|test|describe|context|suite)(?:\.\w+)*(?:\([^()]*\))?|Deno\.test)"#,
            r#"\(\s*(?:"((?:[^"\\]|\\.)*)"|'((?:[^'\\]|\\.)*)'|`([^`]*)`|(?:function\s+)?([A-Za-z_$][\w$]*)\s*[,(])"#,
        ))
        .expect("valid regex")
    });
    let mut found = Vec::new();
    for (offset, line) in lines(source) {
        if line.trim_start().starts_with("//") {
            continue;
        }
        for test in TEST.captures_iter(line) {
            if let Some(name) = (1..=4).find_map(|group| test.get(group)) {
                found.push(FoundRunnable::new(offset + name.start(), "js-test").symbol(name.as_str()));
            }
        }
    }
    found
}

impl ContextProvider for TypeScriptContextProvider {
    fn find_runnables(&self, source: &str) -> Vec<FoundRunnable> {
        js_test_runnables(source)
    }

    fn runnables(&self, cx: RunContext, app: &App) -> Task<Vec<SpawnInTerminal>> {
        if cx.tag.as_ref() != "js-test" {
            return Task::ready(Vec::new());
        }
        let Some(worktree_root) = cx.worktree_root.clone() else {
            return Task::ready(Vec::new());
        };
        let fs = Arc::clone(&self.fs);
        let data = self.combined_package_json_data(&fs, &cx.file, &worktree_root, app);
        app.background_spawn(async move {
            let data = data.await;
            let runner = detect_package_manager(worktree_root, fs, Some(data.clone())).await;
            js_test_tasks(&cx, &data, runner)
        })
    }
}

fn replace_test_name_parameters(test_name: &str) -> String {
    static PATTERN: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"(\$([A-Za-z0-9_\.]+|[\#])|%[psdifjo#\$%])").expect("valid regex"));
    PATTERN.split(test_name).map(regex::escape).collect::<Vec<_>>().join("(.+?)")
}

/// Settings for TypeScript, TSX and JavaScript.
pub(crate) fn settings() -> LanguageSettings {
    LanguageSettings {
        tab_size: NonZeroU32::new(2).expect("non-zero"),
        hard_tabs: false,
        soft_wrap: false,
        preferred_line_length: 120,
        wrap_guides: vec![120],
        formatter: Formatter::Auto,
        code_actions_on_format: FxHashMap::default(),
        remove_trailing_whitespace_on_save: true,
        ensure_final_newline_on_save: true,
        lsp_document_symbols: true,
        use_on_type_format: true,
        auto_indent_on_paste: true,
        word_completions: WordsCompletionMode::Fallback,
    }
}

pub(crate) fn languages(fs: Arc<Fs>, biome: Arc<dyn LspAdapter>) -> Vec<LanguageDef> {
    let tsgo: Arc<dyn LspAdapter> = Arc::new(TsgoLspAdapter::new(Arc::clone(&fs)));
    let context: Arc<dyn ContextProvider> = Arc::new(TypeScriptContextProvider::new(fs));
    vec![
        LanguageDef {
            adapters: vec![Arc::clone(&tsgo), Arc::clone(&biome)],
            context: Some(Arc::clone(&context)),
            ..LanguageDef::new(include_str!("../config/tsx.toml"), settings())
        },
        LanguageDef {
            adapters: vec![Arc::clone(&tsgo), Arc::clone(&biome)],
            context: Some(Arc::clone(&context)),
            ..LanguageDef::new(include_str!("../config/typescript.toml"), settings())
        },
        LanguageDef {
            adapters: vec![tsgo, biome],
            context: Some(context),
            ..LanguageDef::new(include_str!("../config/javascript.toml"), settings())
        },
    ]
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;
    use std::time::SystemTime;

    use language::LanguageConfig;
    use language::RunContext;

    use super::PackageJsonContents;
    use super::replace_test_name_parameters;
    use crate::package_json::PackageJsonData;
    use crate::tests::runnable_contexts;
    use crate::tests::task_line;
    use crate::typescript::js_test_tasks;

    #[test]
    fn package_json_contents_miss_when_mtime_differs() {
        let contents = PackageJsonContents::default();
        let path = Path::new("/w/package.json");
        let package_json: Arc<Path> = path.into();
        let data = PackageJsonData { vitest_package_path: Some(package_json), ..PackageJsonData::default() };
        let mtime = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
        let later = SystemTime::UNIX_EPOCH + Duration::from_secs(2);

        assert_eq!(contents.get(path, mtime), None);
        contents.insert(path.to_path_buf(), mtime, data.clone());
        assert_eq!(contents.get(path, mtime), Some(data));
        assert_eq!(contents.get(path, later), None);
        assert_eq!(contents.get(Path::new("/w/other/package.json"), mtime), None);

        contents.insert(path.to_path_buf(), later, PackageJsonData::default());
        assert_eq!(contents.get(path, later), Some(PackageJsonData::default()));
    }

    #[test]
    fn replace_test_name_parameters_turns_placeholders_into_wildcards() {
        assert_eq!(replace_test_name_parameters("adds $a and %d"), "adds (.+?) and (.+?)");
        assert_eq!(replace_test_name_parameters("a.b(c)"), "a\\.b\\(c\\)");
    }

    #[test]
    fn js_test_tasks_follow_detected_runners() {
        let cx = RunContext {
            tag: "js-test".into(),
            file: PathBuf::from("/w/app/a.test.ts"),
            worktree_root: Some(PathBuf::from("/w")),
            symbol: Some("adds".to_owned()),
            ..RunContext::default()
        };
        let package_json: Arc<Path> = Path::new("/w/app/package.json").into();
        let data = PackageJsonData {
            vitest_package_path: Some(Arc::clone(&package_json)),
            node_package_path: Some(package_json),
            ..PackageJsonData::default()
        };
        let tasks = js_test_tasks(&cx, &data, "pnpm");
        let labels = tasks.iter().map(|task| task.full_label.as_str()).collect::<Vec<_>>();
        assert_eq!(labels, ["vitest test adds", "node file test", "node test adds"]);
        assert_eq!(
            tasks[0].command_label,
            "pnpm exec -- vitest run --no-file-parallelism --testNamePattern \"adds\" /w/app/a.test.ts"
        );
        assert_eq!(tasks[0].cwd, Some(PathBuf::from("/w/app")));

        // Without a symbol only the whole-file run is left.
        let tasks = js_test_tasks(&RunContext { symbol: None, ..cx.clone() }, &data, "pnpm");
        assert_eq!(tasks.len(), 1);
        assert!(js_test_tasks(&cx, &PackageJsonData::default(), "npm").is_empty());
    }

    #[test]
    fn semantic_token_rules_cover_only_what_beats_the_lexer() {
        let [rules, typescript, javascript] = [
            include_str!("../config/tsx.toml"),
            include_str!("../config/typescript.toml"),
            include_str!("../config/javascript.toml"),
        ]
        .map(|config| LanguageConfig::from_toml(config).unwrap().semantic_token_rules);
        assert_eq!(typescript, rules);
        assert_eq!(javascript, rules);
        let style = |token_type: &str| {
            rules.iter().find(|rule| rule.token_type.as_deref() == Some(token_type)).map(|rule| rule.style.clone())
        };
        assert_eq!(style("class"), Some(vec!["type".to_owned()]));
        assert_eq!(style("enum"), Some(vec!["type".to_owned()]));
        assert_eq!(style("enumMember"), Some(vec!["variant".to_owned()]));
        // Same colour as the lexer's in the built-in theme, so left without rules.
        for token_type in ["variable", "parameter", "property", "function", "method", "namespace"] {
            assert_eq!(style(token_type), None, "{token_type}");
        }
        assert!(rules.iter().all(|rule| rule.token_type.is_some() && rule.token_modifiers.is_empty()));
    }

    #[test]
    fn js_test_runnables_name_tests_by_their_first_argument() {
        let source = concat!(
            "describe('calc', () => {\n  it.only(\"adds\", () => {});\n  test.each([1, 2])(`n %d`, (n) => {});\n",
            "  // it('commented', f);\n  commit('no');\n  obj.test('no');\n});\n",
            "Deno.test(function named() {});\nsuite(byName, () => {});\n",
        );
        let found = super::js_test_runnables(source);
        let names = found.iter().map(|found| found.symbol.as_deref().unwrap()).collect::<Vec<_>>();
        assert_eq!(names, ["calc", "adds", "n %d", "named", "byName"]);
        assert!(found.iter().all(|found| source[found.offset..].starts_with(found.symbol.as_deref().unwrap())));
    }

    const CALC_TEST_TS: &str = r#"import { test } from "vitest";

test("adds", () => {});
"#;

    const PACKAGE_JSON: &str = r#"{
  "devDependencies": {
    "vitest": "^3.0.0"
  }
}
"#;

    #[test]
    fn js_tests_run_with_the_runner_in_package_json() {
        let contexts = runnable_contexts(super::js_test_runnables, "ts/calc.test.ts", CALC_TEST_TS);
        let package_json = serde_json::from_str(PACKAGE_JSON).unwrap();
        let data = PackageJsonData::new(Path::new("/w/ts/package.json"), &package_json);
        let tasks = contexts
            .iter()
            .flat_map(|(row, cx)| js_test_tasks(cx, &data, "npm").into_iter().map(move |task| task_line(*row, &task)))
            .collect::<Vec<_>>();
        assert_eq!(
            tasks,
            ["2: npm exec -- vitest run --no-file-parallelism --testNamePattern \"adds\" /w/ts/calc.test.ts (ts)"]
        );
    }
}
