use std::cell::LazyCell;
use std::path::Path;
use std::sync::Arc;

use futures::channel::mpsc;
use globset::GlobSet;
use gpui::App;
use gpui::EntityId;
use gpui::Global;
use gpui::Subscription;
use gpui_shared_string::SharedString;
use gpui_util::post_inc;
use lsp::LanguageServerId;
use lsp::LanguageServerName;
use parking_lot::Mutex;
use parking_lot::RwLock;
use rope::Point;
use rope::Rope;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use sum_tree::Bias;
use unicase::UniCase;

use crate::BinaryStatus;
use crate::CachedLspAdapter;
use crate::ContextProvider;
use crate::File;
use crate::Language;
use crate::LanguageConfig;
use crate::LanguageName;
use crate::LspAdapter;
use crate::ManifestName;
use crate::PLAIN_TEXT;
use crate::language_settings::all_language_settings;

type UserFileTypes = FxHashMap<Arc<str>, (GlobSet, Vec<String>)>;

/// Every language, built at registration: lookups never load anything.
pub struct LanguageRegistry {
    state: RwLock<LanguageRegistryState>,
    lsp_binary_status_tx: ServerStatusSender,
}

struct LanguageRegistryState {
    next_language_server_id: usize,
    languages: Vec<Arc<Language>>,
    lsp_adapters: FxHashMap<LanguageName, Vec<Arc<CachedLspAdapter>>>,
    all_lsp_adapters: FxHashMap<LanguageServerName, Arc<CachedLspAdapter>>,
}

#[derive(Copy, Clone, Default)]
enum LanguageMatchPrecedence {
    #[default]
    Undetermined,
    PathOrContent(usize),
    UserConfigured(usize),
}

type ServerStatus = (Option<EntityId>, LanguageServerName, BinaryStatus);

#[derive(Clone, Default)]
struct ServerStatusSender {
    state: Arc<Mutex<ServerStatusSenderState>>,
}

#[derive(Default)]
struct ServerStatusSenderState {
    next_subscription_id: usize,
    txs: FxHashMap<usize, mpsc::UnboundedSender<ServerStatus>>,
}

struct GlobalLanguageRegistry(Arc<LanguageRegistry>);

impl Global for GlobalLanguageRegistry {}

impl LanguageRegistry {
    #[track_caller]
    pub fn global(cx: &App) -> Arc<Self> {
        Arc::clone(&cx.global::<GlobalLanguageRegistry>().0)
    }

    pub fn try_global(cx: &App) -> Option<Arc<Self>> {
        cx.try_global::<GlobalLanguageRegistry>().map(|registry| Arc::clone(&registry.0))
    }

    pub fn set_global(registry: Arc<Self>, cx: &mut App) {
        cx.set_global(GlobalLanguageRegistry(registry));
    }

    pub fn new() -> Self {
        Self {
            state: RwLock::new(LanguageRegistryState {
                next_language_server_id: 0,
                languages: vec![Arc::clone(&PLAIN_TEXT)],
                lsp_adapters: FxHashMap::default(),
                all_lsp_adapters: FxHashMap::default(),
            }),
            lsp_binary_status_tx: ServerStatusSender::default(),
        }
    }

    /// Registration happens once at startup, before any buffer exists: nothing
    /// re-detects buffer languages or restarts servers afterwards.
    pub fn register_lsp_adapter(&self, language_name: LanguageName, adapter: Arc<dyn LspAdapter>) {
        let mut state = self.state.write();

        let cached = CachedLspAdapter::new(adapter);
        state.lsp_adapters.entry(language_name).or_default().push(Arc::clone(&cached));
        state.all_lsp_adapters.insert(cached.name.clone(), cached);
    }

    pub fn register_language(
        &self,
        config: LanguageConfig,
        context_provider: Option<Arc<dyn ContextProvider>>,
        manifest_name: Option<ManifestName>,
    ) {
        let language = Language::new(config).with_context_provider(context_provider).with_manifest(manifest_name);
        self.state.write().languages.push(Arc::new(language));
    }

    pub fn language_names(&self) -> Vec<LanguageName> {
        let mut result = self.state.read().languages.iter().map(|language| language.name()).collect::<Vec<_>>();
        result.sort_unstable_by_key(|language_name| language_name.as_ref().to_lowercase());
        result
    }

    pub fn language_for_name(&self, name: &str) -> Option<Arc<Language>> {
        let name = UniCase::new(name);
        find_best_match(&self.state.read().languages, |language, current_best_match| match current_best_match {
            LanguageMatchPrecedence::Undetermined if UniCase::new(language.config.name.as_ref()) == name => {
                Some(LanguageMatchPrecedence::PathOrContent(name.len()))
            }
            LanguageMatchPrecedence::Undetermined
            | LanguageMatchPrecedence::UserConfigured(_)
            | LanguageMatchPrecedence::PathOrContent(_) => None,
        })
    }

    pub fn language_for_name_or_extension(&self, string: &str) -> Option<Arc<Language>> {
        let string = UniCase::new(string);
        find_best_match(&self.state.read().languages, |language, current_best_match| {
            let name_matches = || {
                UniCase::new(language.config.name.as_ref()) == string
                    || language.config.matcher.path_suffixes.iter().any(|suffix| UniCase::new(suffix) == string)
            };

            match current_best_match {
                LanguageMatchPrecedence::Undetermined => {
                    name_matches().then_some(LanguageMatchPrecedence::PathOrContent(string.len()))
                }
                LanguageMatchPrecedence::PathOrContent(len) => (string.len() > len && name_matches())
                    .then_some(LanguageMatchPrecedence::PathOrContent(string.len())),
                LanguageMatchPrecedence::UserConfigured(_) => None,
            }
        })
    }

    /// The language the lexer grammar named `grammar` is for: the one with the
    /// grammar's name, or else the first registered one it lexes.
    pub(crate) fn language_for_grammar(&self, grammar: &str) -> Option<Arc<Language>> {
        let state = self.state.read();
        let find = |matches: &dyn Fn(&str) -> bool| {
            state.languages.iter().find(|language| matches(language.config.name.as_ref())).cloned()
        };
        find(&|name| name.eq_ignore_ascii_case(grammar))
            .or_else(|| find(&|name| lexer::grammar(name).is_some_and(|found| found.name() == grammar)))
    }

    pub fn language_for_file(&self, file: &Arc<dyn File>, content: Option<&Rope>, cx: &App) -> Option<Arc<Language>> {
        let user_file_types = all_language_settings(cx);
        let filename = file.path().file_name().unwrap_or_else(|| file.file_name(cx));
        let paths = [Some(file.full_path(cx)), file.file_system_abs_path(cx)];
        let paths = paths.iter().filter_map(Option::as_deref).collect::<SmallVec<[_; 4]>>();
        find_for_file(&self.state.read().languages, Some(filename), &paths, content, Some(&user_file_types.file_types))
    }

    pub fn language_for_file_path(&self, path: &Path) -> Option<Arc<Language>> {
        let filename = path.file_name().and_then(|filename| filename.to_str());
        find_for_file(&self.state.read().languages, filename, &[path], None, None)
    }

    pub fn to_vec(&self) -> Vec<Arc<Language>> {
        self.state.read().languages.clone()
    }

    pub fn lsp_adapters(&self, language_name: &LanguageName) -> Vec<Arc<CachedLspAdapter>> {
        self.state.read().lsp_adapters.get(language_name).cloned().unwrap_or_default()
    }

    pub fn lsp_adapter(
        &self,
        language_name: &LanguageName,
        server_name: &LanguageServerName,
    ) -> Option<Arc<CachedLspAdapter>> {
        self.state
            .read()
            .lsp_adapters
            .get(language_name)?
            .iter()
            .find(|adapter| adapter.name() == *server_name)
            .cloned()
    }

    pub(crate) fn all_lsp_adapters(&self) -> Vec<Arc<CachedLspAdapter>> {
        self.state.read().all_lsp_adapters.values().cloned().collect()
    }

    pub fn update_lsp_binary_status_for_entity(
        &self,
        source: EntityId,
        server_name: LanguageServerName,
        status: BinaryStatus,
    ) {
        self.lsp_binary_status_tx.send(Some(source), server_name, status);
    }

    pub fn next_language_server_id(&self) -> LanguageServerId {
        self.state.write().next_language_server_id()
    }

    pub fn language_server_binary_statuses(
        &self,
    ) -> (mpsc::UnboundedReceiver<(Option<EntityId>, LanguageServerName, BinaryStatus)>, Subscription) {
        self.lsp_binary_status_tx.subscribe()
    }
}

impl Default for LanguageRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl LanguageRegistryState {
    fn next_language_server_id(&mut self) -> LanguageServerId {
        LanguageServerId(post_inc(&mut self.next_language_server_id))
    }
}

fn find_for_file(
    languages: &[Arc<Language>],
    filename: Option<&str>,
    paths: &[&Path],
    content: Option<&Rope>,
    user_file_types: Option<&UserFileTypes>,
) -> Option<Arc<Language>> {
    // `Path.extension()` returns None for files with a leading '.'
    // and no other extension which is not the desired behavior here,
    // as we want `.zshrc` to result in extension being `Some("zshrc")`
    let extension = filename.and_then(|filename| filename.split('.').next_back());
    let path_suffixes = [extension, filename]
        .into_iter()
        .chain(paths.iter().map(|path| path.to_str()))
        .filter_map(|suffix| suffix.map(|suffix| (suffix, globset::Candidate::new(suffix))))
        .collect::<SmallVec<[_; 6]>>();
    let content = LazyCell::new(|| {
        content.map(|content| {
            let end = content.clip_point(Point::new(0, 256), Bias::Left);
            let end = content.point_to_offset(end);
            content.chunks_in_range(0..end).collect::<String>()
        })
    });

    find_best_match(languages, move |language, current_best_match| {
        let (language_name, matcher) = (&language.config.name, &language.config.matcher);
        let path_matches_default_suffix = || {
            let len = matcher.path_suffixes.iter().fold(0, |acc: usize, path_suffix: &SharedString| {
                let ext = ".".to_owned() + path_suffix;
                let matched_suffix_len = path_suffixes
                    .iter()
                    .find(|(suffix, _)| suffix.ends_with(&ext) || *suffix == path_suffix.as_str())
                    .map(|(suffix, _)| suffix.len());

                matched_suffix_len.map_or(acc, |len| acc.max(len))
            });
            (len > 0).then_some(len)
        };

        let path_matches_custom_suffix = || {
            let (custom_suffixes, _) = user_file_types.and_then(|types| types.get(language_name.as_ref()))?;
            path_suffixes
                .iter()
                .find(|(_, candidate)| custom_suffixes.is_match_candidate(candidate))
                .map(|(suffix, _)| suffix.len())
        };

        let content_matches = || {
            matcher
                .first_line_pattern
                .as_ref()
                .is_some_and(|pattern| content.as_ref().is_some_and(|content| pattern.is_match(content)))
        };

        // Only return a match for the given file if we have a better match than
        // the current one.
        match current_best_match {
            LanguageMatchPrecedence::PathOrContent(current_len) => {
                if let Some(len) = path_matches_custom_suffix() {
                    // >= because user config should win tie with system ext len
                    (len >= current_len).then_some(LanguageMatchPrecedence::UserConfigured(len))
                } else if let Some(len) = path_matches_default_suffix() {
                    // >= because user config should win tie with system ext len
                    (len >= current_len).then_some(LanguageMatchPrecedence::PathOrContent(len))
                } else {
                    None
                }
            }
            LanguageMatchPrecedence::Undetermined => {
                if let Some(len) = path_matches_custom_suffix() {
                    Some(LanguageMatchPrecedence::UserConfigured(len))
                } else if let Some(len) = path_matches_default_suffix() {
                    Some(LanguageMatchPrecedence::PathOrContent(len))
                } else if content_matches() {
                    Some(LanguageMatchPrecedence::PathOrContent(1))
                } else {
                    None
                }
            }
            LanguageMatchPrecedence::UserConfigured(_) => None,
        }
    })
}

/// The best-scoring language; among equals the one registered last.
fn find_best_match(
    languages: &[Arc<Language>],
    callback: impl Fn(&Language, LanguageMatchPrecedence) -> Option<LanguageMatchPrecedence>,
) -> Option<Arc<Language>> {
    languages
        .iter()
        .rev()
        .fold(None, |best_language_match, language| {
            let current_match_type =
                best_language_match.as_ref().map_or_else(LanguageMatchPrecedence::default, |(_, score)| *score);
            let language_score = callback(language, current_match_type);

            match (language_score, current_match_type) {
                // no current best, so our candidate is better
                (
                    Some(LanguageMatchPrecedence::PathOrContent(_) | LanguageMatchPrecedence::UserConfigured(_)),
                    LanguageMatchPrecedence::Undetermined,
                ) => language_score.map(|new_score| (language, new_score)),

                // our candidate is better only if the name is longer
                (
                    Some(LanguageMatchPrecedence::PathOrContent(new_len)),
                    LanguageMatchPrecedence::PathOrContent(current_len)
                    | LanguageMatchPrecedence::UserConfigured(current_len),
                )
                | (
                    Some(LanguageMatchPrecedence::UserConfigured(new_len)),
                    LanguageMatchPrecedence::UserConfigured(current_len),
                ) => {
                    if new_len > current_len {
                        language_score.map(|new_score| (language, new_score))
                    } else {
                        best_language_match
                    }
                }

                // our candidate is better if the name is longer or equal to
                (
                    Some(LanguageMatchPrecedence::UserConfigured(new_len)),
                    LanguageMatchPrecedence::PathOrContent(current_len),
                ) => {
                    if new_len >= current_len {
                        language_score.map(|new_score| (language, new_score))
                    } else {
                        best_language_match
                    }
                }
                // no candidate, use current best
                (None | Some(LanguageMatchPrecedence::Undetermined), _) => best_language_match,
            }
        })
        .map(|(language, _)| Arc::clone(language))
}

impl ServerStatusSender {
    fn subscribe(&self) -> (mpsc::UnboundedReceiver<ServerStatus>, Subscription) {
        let (tx, rx) = mpsc::unbounded();
        let subscription_id = {
            let mut state = self.state.lock();
            let subscription_id = post_inc(&mut state.next_subscription_id);
            state.txs.insert(subscription_id, tx);
            subscription_id
        };
        let state = Arc::clone(&self.state);
        let subscription = Subscription::new(move || {
            state.lock().txs.remove(&subscription_id);
        });
        (rx, subscription)
    }

    fn send(&self, source: Option<EntityId>, name: LanguageServerName, status: BinaryStatus) {
        let mut state = self.state.lock();
        state.txs.retain(|_, tx| tx.unbounded_send((source, name.clone(), status.clone())).is_ok());
    }
}

#[cfg(test)]
mod tests {
    use globset::Glob;
    use globset::GlobSetBuilder;

    use super::*;

    fn registry() -> LanguageRegistry {
        let registry = LanguageRegistry::new();
        for config in [
            "name = \"Rust\"\npath_suffixes = [\"rs\"]",
            "name = \"JSON\"\npath_suffixes = [\"json\"]",
            "name = \"JSONC\"\npath_suffixes = [\"jsonc\", \"tsconfig.json\"]",
            "name = \"Shell Script\"\npath_suffixes = [\"sh\"]\nfirst_line_pattern = '^#!.*\\bbash\\b'",
            "name = \"Go Mod\"\npath_suffixes = [\"mod\"]",
        ] {
            registry.register_language(config_from(config), None, None);
        }
        registry
    }

    fn config_from(toml: &str) -> LanguageConfig {
        LanguageConfig::from_toml(&format!("{toml}\nauto_indent_using_last_non_empty_line = true")).unwrap()
    }

    fn name(language: Option<Arc<Language>>) -> Option<String> {
        language.map(|language| language.name().as_ref().to_owned())
    }

    #[test]
    fn registered_languages_are_built_and_listed_by_name() {
        let registry = registry();
        let manifest = ManifestName::from(SharedString::new_static("Cargo.toml"));
        registry.register_language(
            config_from("name = \"TOML\"\npath_suffixes = [\"toml\"]"),
            None,
            Some(manifest.clone()),
        );
        assert_eq!(
            registry.language_names().iter().map(AsRef::as_ref).collect::<Vec<&str>>(),
            ["Go Mod", "JSON", "JSONC", "Plain Text", "Rust", "Shell Script", "TOML"]
        );
        assert_eq!(registry.to_vec().len(), 7);
        let toml = registry.language_for_name("TOML").unwrap();
        assert_eq!(toml.manifest(), Some(&manifest));
        assert!(Arc::ptr_eq(&toml, &registry.language_for_file_path(Path::new("Cargo.toml")).unwrap()));
    }

    #[test]
    fn language_for_name_ignores_case_and_not_extensions() {
        let registry = registry();
        assert_eq!(name(registry.language_for_name("rust")).as_deref(), Some("Rust"));
        assert_eq!(name(registry.language_for_name("Plain Text")).as_deref(), Some("Plain Text"));
        assert_eq!(name(registry.language_for_name("rs")), None);

        assert_eq!(name(registry.language_for_name_or_extension("RS")).as_deref(), Some("Rust"));
        assert_eq!(name(registry.language_for_name_or_extension("jsonc")).as_deref(), Some("JSONC"));
        assert_eq!(name(registry.language_for_name_or_extension("nope")), None);
    }

    #[test]
    fn language_for_file_path_prefers_the_longest_suffix() {
        let registry = registry();
        let for_path = |path: &str| name(registry.language_for_file_path(Path::new(path)));
        assert_eq!(for_path("src/main.rs").as_deref(), Some("Rust"));
        assert_eq!(for_path("a/package.json").as_deref(), Some("JSON"));
        assert_eq!(for_path("a/tsconfig.json").as_deref(), Some("JSONC"));
        assert_eq!(for_path("notes.txt").as_deref(), Some("Plain Text"));
        assert_eq!(for_path("Makefile"), None);
    }

    #[test]
    fn find_for_file_uses_the_first_line_and_user_file_types() {
        let registry = registry();
        let languages = registry.to_vec();
        let script = Rope::from("#!/usr/bin/env bash\necho hi\n");
        let find = |path: &str, content: Option<&Rope>, user: Option<&UserFileTypes>| {
            name(find_for_file(
                &languages,
                Path::new(path).file_name().and_then(|name| name.to_str()),
                &[],
                content,
                user,
            ))
        };
        assert_eq!(find("run", Some(&script), None).as_deref(), Some("Shell Script"));
        assert_eq!(find("run", None, None), None);
        // A path suffix beats the first line.
        assert_eq!(find("run.rs", Some(&script), None).as_deref(), Some("Rust"));

        let mut globs = GlobSetBuilder::new();
        globs.add(Glob::new("*.rs").unwrap());
        let user: UserFileTypes =
            std::iter::once((Arc::from("Go Mod"), (globs.build().unwrap(), vec!["*.rs".to_owned()]))).collect();
        assert_eq!(find("main.rs", None, Some(&user)).as_deref(), Some("Go Mod"));
        assert_eq!(find("go.mod", None, Some(&user)).as_deref(), Some("Go Mod"));
        assert_eq!(find("a.json", None, Some(&user)).as_deref(), Some("JSON"));
    }

    #[test]
    fn language_for_grammar_prefers_the_grammar_name_then_what_it_lexes() {
        let registry = registry();
        let grammar = |language: &str| lexer::grammar(language).unwrap().name();
        assert_eq!(name(registry.language_for_grammar(grammar("Rust"))).as_deref(), Some("Rust"));
        assert_eq!(name(registry.language_for_grammar("json")).as_deref(), Some("JSON"));
        assert_eq!(name(registry.language_for_grammar(grammar("Shell Script"))).as_deref(), Some("Shell Script"));
        assert_eq!(name(registry.language_for_grammar("zig")), None);
    }
}
