use std::num::NonZeroU32;
use std::sync::Arc;

use async_trait::async_trait;
use exception::Exception;
use fs::Fs;
use gpui::App;
use gpui::AppContext as _;
use gpui::AsyncApp;
use gpui::SharedString;
use gpui::Task;
use language::ContextProvider;
use language::FoundRunnable;
use language::LanguageName;
use language::LanguageRegistry;
use language::LspAdapter;
use language::LspAdapterDelegate;
use language::RunContext;
use language::language_settings::AllLanguageSettings;
use language::language_settings::Formatter;
use language::language_settings::LanguageSettings;
use language::language_settings::WordsCompletionMode;
use lsp::LanguageServerBinary;
use lsp::LanguageServerName;
use lsp_types::Uri;
use rustc_hash::FxHashMap;
use serde_json::Value;
use serde_json::json;
use task::RunnableTag;
use task::SpawnInTerminal;

use crate::LanguageDef;
use crate::npx;
use crate::package_json::PackageJsonData;

struct JsonTaskProvider {
    fs: Arc<Fs>,
}

impl ContextProvider for JsonTaskProvider {
    fn scans_file(&self, file_name: &str) -> bool {
        is_manifest(file_name)
    }

    fn find_runnables(&self, source: &str) -> Vec<FoundRunnable> {
        manifest_scripts(source)
    }

    fn runnables(&self, cx: RunContext, app: &App) -> Task<Vec<SpawnInTerminal>> {
        let Some(script) = cx.capture("script").map(ToOwned::to_owned) else {
            return Task::ready(Vec::new());
        };
        let file_name = cx.file.file_name().and_then(|name| name.to_str());
        match (cx.tag.as_ref(), file_name) {
            ("package-script", Some("package.json")) => {
                let fs = Arc::clone(&self.fs);
                app.background_spawn(async move {
                    let package_json = fs
                        .load(&cx.file)
                        .await
                        .ok()
                        .and_then(|contents| serde_json::from_str::<FxHashMap<String, Value>>(&contents).ok());
                    let package_manager = package_json
                        .and_then(|package_json| PackageJsonData::new(&cx.file, &package_json).package_manager);
                    vec![package_script_task(&cx, package_manager.unwrap_or("npm"), script)]
                })
            }
            ("composer-script", Some("composer.json")) => Task::ready(vec![composer_script_task(&cx, script)]),
            _ => Task::ready(Vec::new()),
        }
    }
}

/// Whether a JSON file of this name has scripts to run.
fn is_manifest(file_name: &str) -> bool {
    matches!(file_name, "package.json" | "composer.json")
}

/// The keys of the top-level `scripts` object, as `script`.
fn manifest_scripts(source: &str) -> Vec<FoundRunnable> {
    let bytes = source.as_bytes();
    let mut found = Vec::new();
    let mut depth = 0;
    let mut in_scripts = false;
    let mut offset = 0;
    while offset < bytes.len() {
        match bytes[offset] {
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                depth -= 1;
                in_scripts &= depth >= 2;
            }
            b'"' => {
                let start = offset + 1;
                let mut end = start;
                while end < bytes.len() && bytes[end] != b'"' {
                    end += if bytes[end] == b'\\' { 2 } else { 1 };
                }
                let end = end.min(bytes.len());
                let after = source[(end + 1).min(source.len())..].trim_start();
                if let Some(value) = after.strip_prefix(':') {
                    let key = &source[start..end];
                    if in_scripts && depth == 2 {
                        let mut runnable = FoundRunnable::new(start, "package-script").capture("script", key);
                        runnable.tags.push(RunnableTag("composer-script".into()));
                        found.push(runnable);
                    } else if depth == 1 && key == "scripts" && value.trim_start().starts_with('{') {
                        in_scripts = true;
                    }
                }
                offset = end;
            }
            _ => {}
        }
        offset += 1;
    }
    found
}

fn package_script_task(cx: &RunContext, package_manager: &str, script: String) -> SpawnInTerminal {
    SpawnInTerminal::new(format!("package script {script}"), package_manager, vec!["run".into(), script], cx.dir())
}

fn composer_script_task(cx: &RunContext, script: String) -> SpawnInTerminal {
    let dir = cx.dir().unwrap_or_default().to_string_lossy().into_owned();
    SpawnInTerminal::new(
        format!("composer script {script}"),
        "composer",
        vec!["-d".into(), dir, script],
        cx.worktree_root.clone(),
    )
}

struct JsonLspAdapter;

#[async_trait(?Send)]
impl LspAdapter for JsonLspAdapter {
    fn name(&self) -> LanguageServerName {
        LanguageServerName("json-language-server".into())
    }

    fn binary_name(&self) -> String {
        "vscode-json-language-server".into()
    }

    async fn check_if_user_installed(
        &self,
        delegate: &Arc<LspAdapterDelegate>,
        _: &AsyncApp,
    ) -> Option<LanguageServerBinary> {
        npx::node_server_binary(
            delegate,
            &["vscode-langservers-extracted"],
            "vscode-json-language-server",
            &["--stdio"],
        )
        .await
    }

    async fn initialization_options(
        self: Arc<Self>,
        _: &Arc<LspAdapterDelegate>,
        _: &mut AsyncApp,
    ) -> Result<Option<Value>, Exception> {
        Ok(Some(json!({
            "provideFormatter": true
        })))
    }

    async fn workspace_configuration(
        self: Arc<Self>,
        _: &Arc<LspAdapterDelegate>,
        _: Option<Uri>,
        cx: &mut AsyncApp,
    ) -> Result<Value, Exception> {
        Ok(cx.update(|cx| {
            let schemas = schema_associations(&jsonc_globs(&LanguageRegistry::global(cx), cx));

            // This can be viewed via `dev: open language server logs` -> `json-language-server` ->
            // `Server Info`
            serde_json::json!({
                "json": {
                    "format": {
                        "enable": true,
                    },
                    "validate": {
                        "enable": true,
                    },
                    "schemas": schemas
                }
            })
        }))
    }

    fn language_ids(&self) -> FxHashMap<LanguageName, String> {
        [(LanguageName::new_static("JSON"), "json".into()), (LanguageName::new_static("JSONC"), "jsonc".into())]
            .into_iter()
            .collect()
    }

    async fn process_completions(&self, items: &mut [lsp_types::CompletionItem]) {
        unquote_filter_texts(items);
    }
}

/// Globs matching every JSONC file: the language's path suffixes plus `file_types` overrides.
fn jsonc_globs(languages: &LanguageRegistry, cx: &App) -> Vec<SharedString> {
    let extension_globs = languages
        .language_for_name("JSONC")
        .map(|language| language.path_suffixes().to_vec())
        .into_iter()
        .flatten()
        // Path suffixes can be entire file names or just their extensions.
        .flat_map(|path_suffix| [format!("*.{path_suffix}").into(), path_suffix]);
    let override_globs = AllLanguageSettings::get_global(cx)
        .file_types
        .get("JSONC")
        .into_iter()
        .flat_map(|(_, glob_strings)| glob_strings.iter().map(SharedString::from));
    extension_globs.chain(override_globs).collect()
}

/// The server downloads the SchemaStore schemas itself; the JSONC schema is inline.
fn schema_associations(jsonc_globs: &[SharedString]) -> Value {
    json!([
        {
            "fileMatch": ["tsconfig*.json"],
            "url": "https://json.schemastore.org/tsconfig.json"
        },
        {
            "fileMatch": ["package.json"],
            "url": "https://json.schemastore.org/package.json"
        },
        {
            "fileMatch": jsonc_globs,
            "schema": { "allowTrailingCommas": true }
        },
    ])
}

/// The server quotes `filterText` (or the label), but the query never includes the opening
/// quote, which skews fuzzy match scores.
fn unquote_filter_texts(items: &mut [lsp_types::CompletionItem]) {
    for item in items {
        let filter_text = item.filter_text.as_deref().unwrap_or(&item.label);
        if filter_text.starts_with('"')
            && let Ok(unquoted) = serde_json::from_str::<String>(filter_text)
        {
            item.filter_text = Some(unquoted);
        }
    }
}

/// Settings for JSON and JSONC.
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

pub(crate) fn languages(biome: Arc<dyn LspAdapter>, fs: Arc<Fs>) -> Vec<LanguageDef> {
    let adapter: Arc<dyn LspAdapter> = Arc::new(JsonLspAdapter);
    let context: Arc<dyn ContextProvider> = Arc::new(JsonTaskProvider { fs });
    vec![
        LanguageDef {
            adapters: vec![Arc::clone(&adapter), Arc::clone(&biome)],
            context: Some(Arc::clone(&context)),
            ..LanguageDef::new(include_str!("../config/json.toml"), settings())
        },
        LanguageDef {
            adapters: vec![adapter, biome],
            context: Some(context),
            file_types: &["tsconfig*.json"],
            ..LanguageDef::new(include_str!("../config/jsonc.toml"), settings())
        },
    ]
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::tests::runnable_contexts;
    use crate::tests::task_line;

    #[test]
    fn script_tasks_run_from_the_manifest_folder() {
        let cx = RunContext {
            file: PathBuf::from("/w/pkg/package.json"),
            worktree_root: Some(PathBuf::from("/w")),
            ..RunContext::default()
        };
        let task = package_script_task(&cx, "pnpm", "build".to_owned());
        assert_eq!(task.full_label, "package script build");
        assert_eq!(task.command_label, "pnpm run build");
        assert_eq!(task.cwd, Some(PathBuf::from("/w/pkg")));

        let task = composer_script_task(&cx, "test".to_owned());
        assert_eq!(task.full_label, "composer script test");
        assert_eq!(task.command_label, "composer -d /w/pkg test");
        assert_eq!(task.cwd, Some(PathBuf::from("/w")));
    }

    #[test]
    fn schema_associations_use_schemastore_and_inline_jsonc() {
        let schemas = schema_associations(&["*.jsonc".into(), "jsonc".into()]);
        assert_eq!(
            schemas,
            json!([
                { "fileMatch": ["tsconfig*.json"], "url": "https://json.schemastore.org/tsconfig.json" },
                { "fileMatch": ["package.json"], "url": "https://json.schemastore.org/package.json" },
                { "fileMatch": ["*.jsonc", "jsonc"], "schema": { "allowTrailingCommas": true } },
            ])
        );
    }

    #[test]
    fn only_manifests_are_scanned() {
        assert!(is_manifest("package.json"));
        assert!(is_manifest("composer.json"));
        assert!(!is_manifest("package-lock.json"));
        assert!(!is_manifest("tsconfig.json"));
    }

    #[test]
    fn manifest_scripts_are_the_keys_of_the_top_level_scripts_object() {
        let source = r#"{
  "name": "scripts",
  "config": { "scripts": { "no": "x" } },
  "scripts": {
    "build": "tsc { \"scripts\": 1 }",
    "lint:fix": "eslint"
  },
  "after": { "x": "y" }
}"#;
        let found = manifest_scripts(source);
        let scripts = found.iter().map(|found| found.captures["script"].as_str()).collect::<Vec<_>>();
        assert_eq!(scripts, ["build", "lint:fix"]);
        assert!(source[found[0].offset..].starts_with("build\""));
        let tags = found[0].tags.iter().map(|tag| tag.0.as_ref()).collect::<Vec<_>>();
        assert_eq!(tags, ["package-script", "composer-script"]);
    }

    const PACKAGE_JSON: &str = r#"{
  "packageManager": "pnpm@9.0.0",
  "scripts": {
    "build": "tsc"
  }
}
"#;

    #[test]
    fn package_json_scripts_run_with_its_package_manager() {
        let contexts = runnable_contexts(manifest_scripts, "json/package.json", PACKAGE_JSON);
        let tags = contexts.iter().map(|(row, cx)| (*row, cx.tag.as_ref())).collect::<Vec<_>>();
        assert_eq!(tags, [(3, "package-script"), (3, "composer-script")]);
        let (row, cx) = &contexts[0];
        let data = PackageJsonData::new(&cx.file, &serde_json::from_str(PACKAGE_JSON).unwrap());
        let task = package_script_task(cx, data.package_manager.unwrap(), cx.capture("script").unwrap().to_owned());
        assert_eq!(task_line(*row, &task), "3: pnpm run build (json)");
    }

    const COMPOSER_JSON: &str = r#"{
  "scripts": {
    "lint": "phpcs"
  }
}
"#;

    #[test]
    fn composer_scripts_run_against_the_manifest_folder() {
        let contexts = runnable_contexts(manifest_scripts, "json/php/composer.json", COMPOSER_JSON);
        let (row, cx) = contexts.iter().find(|(_, cx)| cx.tag.as_ref() == "composer-script").unwrap();
        let task = composer_script_task(cx, cx.capture("script").unwrap().to_owned());
        assert_eq!(task_line(*row, &task), "2: composer -d /w/json/php lint (.)");
    }
}
