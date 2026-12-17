use std::sync::Arc;

use fs::Fs;
use gpui::App;
use language::ContextProvider;
use language::LanguageConfig;
use language::LanguageRegistry;
use language::LspAdapter;
use language::ManifestName;
use language::ManifestProvider;
use language::PLAIN_TEXT;
use language::language_settings::AllLanguageSettings;
use language::language_settings::LanguageSettings;
use project::library::LibraryProviders;
use python::PyprojectTomlManifestProvider;
use rust::CargoLibraryProvider;
use rust::CargoManifestProvider;

mod bash;
mod biome;
mod css;
mod diff;
mod env;
mod fish;
mod git_commit;
mod go;
mod html;
mod json;
mod log;
mod markdown;
mod npx;
mod package_json;
mod plain_text;
mod python;
mod rust;
mod terraform;
mod tombi;
mod tsgo;
mod typescript;
mod yaml;

pub(crate) use package_json::PackageJson;

pub fn init(languages: &LanguageRegistry, fs: Arc<Fs>, cx: &mut App) {
    let biome: Arc<dyn LspAdapter> = Arc::new(biome::BiomeLspAdapter::new(Arc::clone(&fs)));
    let definitions = [
        bash::languages(),
        css::languages(Arc::clone(&biome)),
        diff::languages(),
        env::languages(),
        fish::languages(),
        git_commit::languages(),
        go::languages(),
        html::languages(),
        json::languages(Arc::clone(&biome), Arc::clone(&fs)),
        log::languages(),
        markdown::languages(),
        python::languages(),
        rust::languages(),
        terraform::languages(),
        tombi::languages(),
        typescript::languages(fs, biome),
        yaml::languages(),
    ];
    for definition in definitions.into_iter().flatten() {
        register(languages, definition, cx);
    }
    AllLanguageSettings::register(PLAIN_TEXT.name(), plain_text::settings(), &[], cx);

    let manifest_providers: [Arc<dyn ManifestProvider>; 2] =
        [Arc::from(CargoManifestProvider), Arc::from(PyprojectTomlManifestProvider)];
    for provider in manifest_providers {
        project::ManifestProvidersStore::global(cx).register(provider);
    }
    LibraryProviders::register(Arc::new(CargoLibraryProvider), cx);
}

/// Each line of `source`, without its line break, and the offset it starts at.
pub(crate) fn lines(source: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0;
    source.split_inclusive('\n').map(move |line| {
        let start = offset;
        offset += line.len();
        (start, line.trim_end_matches(['\n', '\r']))
    })
}

/// The identifier `text` starts with.
pub(crate) fn leading_word(text: &str) -> &str {
    let end = text.find(|char: char| !char.is_alphanumeric() && char != '_').unwrap_or(text.len());
    &text[..end]
}

/// Everything that defines a language; each language module builds its own.
pub(crate) struct LanguageDef {
    /// Source of the language's `config/{lang}.toml`, via `include_str!`.
    config: &'static str,
    /// Language servers in start order; the first is the primary server.
    adapters: Vec<Arc<dyn LspAdapter>>,
    context: Option<Arc<dyn ContextProvider>>,
    manifest_name: Option<ManifestName>,
    settings: LanguageSettings,
    /// File globs that select the language before path suffixes do.
    file_types: &'static [&'static str],
}

impl LanguageDef {
    /// A language with no servers or tasks.
    pub(crate) const fn new(config: &'static str, settings: LanguageSettings) -> Self {
        Self { config, adapters: Vec::new(), context: None, manifest_name: None, settings, file_types: &[] }
    }

    fn parse_config(&self) -> LanguageConfig {
        LanguageConfig::from_toml(self.config).unwrap_or_else(|error| panic!("invalid language config: {error:#}"))
    }
}

fn register(languages: &LanguageRegistry, definition: LanguageDef, cx: &mut App) {
    let config = definition.parse_config();
    let LanguageDef { adapters, context, manifest_name, settings, file_types, .. } = definition;
    AllLanguageSettings::register(config.name.clone(), settings, file_types, cx);
    for adapter in adapters {
        languages.register_lsp_adapter(config.name.clone(), adapter);
    }
    languages.register_language(config, context, manifest_name);
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::path::PathBuf;

    use language::FoundRunnable;
    use language::RunContext;
    use language::language_settings::Formatter;
    use language::language_settings::WordsCompletionMode;
    use task::SpawnInTerminal;

    use super::*;

    /// What `scan` finds in `source`, the file `/w/<file>`: each runnable's row and one `RunContext`
    /// per tag, as the editor builds them.
    pub(crate) fn runnable_contexts(
        scan: fn(&str) -> Vec<FoundRunnable>,
        file: &str,
        source: &str,
    ) -> Vec<(usize, RunContext)> {
        let mut result = Vec::new();
        for found in scan(source) {
            let row = source[..found.offset].matches('\n').count();
            for tag in &found.tags {
                let context = RunContext {
                    tag: tag.0.clone(),
                    captures: found.captures.clone(),
                    file: Path::new("/w").join(file),
                    worktree_root: Some(PathBuf::from("/w")),
                    symbol: found.symbol.clone(),
                };
                result.push((row, context));
            }
        }
        result
    }

    /// `row: command label (cwd)`, with the cwd relative to the worktree `/w`.
    pub(crate) fn task_line(row: usize, task: &SpawnInTerminal) -> String {
        let cwd = task.cwd.as_deref().map_or_else(
            || "none".to_owned(),
            |cwd| match cwd.strip_prefix("/w") {
                Ok(relative) if relative.as_os_str().is_empty() => ".".to_owned(),
                Ok(relative) => relative.display().to_string(),
                Err(_) => cwd.display().to_string(),
            },
        );
        format!("{row}: {} ({cwd})", task.command_label)
    }

    /// Every `config/{lang}.toml` name, read from disk so tests see files no language registers.
    fn config_langs() -> Vec<String> {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/config");
        let mut langs: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| Some(entry.ok()?.file_name().to_str()?.strip_suffix(".toml")?.to_owned()))
            .collect();
        langs.sort_unstable();
        langs
    }

    fn load_config(lang: &str) -> LanguageConfig {
        let path = format!("{}/config/{lang}.toml", env!("CARGO_MANIFEST_DIR"));
        LanguageConfig::from_toml(&std::fs::read_to_string(&path).unwrap())
            .unwrap_or_else(|error| panic!("{path}: {error:#}"))
    }

    #[test]
    fn lines_carry_their_offsets_and_leading_word_stops_at_punctuation() {
        assert_eq!(lines("a\r\n\nbc").collect::<Vec<_>>(), [(0, "a"), (3, ""), (4, "bc")]);
        assert_eq!(leading_word("test_a(x)"), "test_a");
        assert_eq!(leading_word("(x)"), "");
    }

    #[test]
    fn every_config_file_loads() {
        let langs = config_langs();
        assert!(langs.len() > 20);
        for lang in langs {
            assert!(!load_config(&lang).name.as_ref().is_empty());
        }
    }

    #[test]
    fn language_settings_differ_where_languages_need_it() {
        assert_eq!(rust::settings(), *AllLanguageSettings::default().fallback);

        assert!(go::settings().hard_tabs && go::mod_settings().hard_tabs);
        assert!(go::settings().code_actions_on_format.contains_key("source.organizeImports"));
        assert!(go::mod_settings().code_actions_on_format.is_empty());

        for settings in
            [json::settings(), typescript::settings(), yaml::settings(), markdown::settings(), terraform::settings()]
        {
            assert_eq!(settings.tab_size.get(), 2);
        }
        assert!(!yaml::settings().auto_indent_on_paste);

        for settings in [diff::settings(), log::settings()] {
            assert!(!settings.remove_trailing_whitespace_on_save && !settings.ensure_final_newline_on_save);
        }
        assert_eq!(log::settings().word_completions, WordsCompletionMode::Disabled);

        let markdown = markdown::settings();
        assert!(markdown.soft_wrap);
        assert_eq!(markdown.word_completions, WordsCompletionMode::Disabled);

        for settings in [plain_text::settings(), git_commit::settings()] {
            assert!(settings.soft_wrap);
        }

        assert!(matches!(python::settings().formatter, Formatter::LanguageServer(_)));
    }
}
