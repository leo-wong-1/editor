use std::collections::hash_map;
use std::fmt;
use std::fmt::Display;
use std::fmt::Formatter;
use std::path::Path;
use std::sync::Arc;

use anyhow::Result;
use anyhow::anyhow;
use futures::channel::mpsc;
use futures::channel::oneshot;
use futures::future::FutureExt as _;
use globset::GlobSet;
use gpui::App;
use gpui::BackgroundExecutor;
use gpui::EntityId;
use gpui::Global;
use gpui::Subscription;
use gpui_util::post_inc;
use language_core::BinaryStatus;
use language_core::LanguageId;
use language_core::LanguageMatcher;
use language_core::LanguageName;
use language_core::ManifestName;
use lsp::LanguageServerId;
use lsp::LanguageServerName;
use parking_lot::Mutex;
use parking_lot::RwLock;
use rope::Rope;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::CachedLspAdapter;
use crate::File;
use crate::Language;
use crate::LspAdapter;
use crate::PLAIN_TEXT;
use crate::available_languages::AvailableLanguage;
use crate::available_languages::AvailableLanguages;
use crate::available_languages::LanguageLoader;
use crate::language_settings::all_language_settings;

pub struct LanguageRegistry {
    state: RwLock<LanguageRegistryState>,
    executor: BackgroundExecutor,
    lsp_binary_status_tx: ServerStatusSender,
}

struct LanguageRegistryState {
    next_language_server_id: usize,
    languages: Vec<Arc<Language>>,
    available_languages: AvailableLanguages,
    lsp_adapters: FxHashMap<LanguageName, Vec<Arc<CachedLspAdapter>>>,
    all_lsp_adapters: FxHashMap<LanguageServerName, Arc<CachedLspAdapter>>,
    loading_languages: FxHashMap<LanguageId, Vec<oneshot::Sender<Result<Arc<Language>>>>>,
    subscription: watch::Sender<()>,
    version: usize,
    reload_count: usize,
}

#[derive(Debug)]
struct LanguageNotFound;

impl Display for LanguageNotFound {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "language not found")
    }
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

    pub fn new(executor: BackgroundExecutor) -> Self {
        let this = Self {
            state: RwLock::new(LanguageRegistryState {
                next_language_server_id: 0,
                languages: Vec::new(),
                available_languages: AvailableLanguages::default(),
                loading_languages: FxHashMap::default(),
                lsp_adapters: FxHashMap::default(),
                all_lsp_adapters: FxHashMap::default(),
                subscription: watch::channel(()).0,
                version: 0,
                reload_count: 0,
            }),
            lsp_binary_status_tx: ServerStatusSender::default(),
            executor,
        };
        this.add(PLAIN_TEXT.clone());
        this
    }

    pub fn register_lsp_adapter(&self, language_name: LanguageName, adapter: Arc<dyn LspAdapter>) {
        let mut state = self.state.write();

        let cached = CachedLspAdapter::new(adapter);
        state.lsp_adapters.entry(language_name).or_default().push(Arc::clone(&cached));
        state.all_lsp_adapters.insert(cached.name.clone(), Arc::clone(&cached));
        state.version += 1;
        state.subscription.send(()).ok();
    }

    /// Adds a language to the registry, which can be loaded if needed.
    pub fn register_language(
        &self,
        name: LanguageName,
        matcher: Arc<LanguageMatcher>,
        hidden: bool,
        manifest_name: Option<ManifestName>,
        load: LanguageLoader,
    ) {
        let state = &mut *self.state.write();

        let was_loaded = state.available_languages.register(name.clone(), matcher, hidden, manifest_name, load);
        if was_loaded {
            state.languages.retain(|language| language.name() != name);
        }

        state.version += 1;
        state.reload_count += 1;
        state.subscription.send(()).ok();
    }

    pub fn language_names(&self) -> Vec<LanguageName> {
        let state = self.state.read();
        let mut result = state.available_languages.unloaded_language_names();
        result.extend(state.languages.iter().map(|language| language.config.name.clone()));
        result.sort_unstable_by_key(|language_name| language_name.as_ref().to_lowercase());
        result
    }

    /// Add a pre-loaded language to the registry.
    fn add(&self, language: Arc<Language>) {
        let mut state = self.state.write();
        state.available_languages.add(AvailableLanguage {
            id: language.id,
            name: language.name(),
            matcher: Arc::clone(&language.config.matcher),
            hidden: language.config.hidden,
            manifest_name: None,
            load: Arc::new(|| async { Err(anyhow!("already loaded")) }.boxed()),
            loaded: true,
        });
        state.add(language);
    }

    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.state.read().subscription.receiver()
    }

    /// Returns the number of times that the registry has been reloaded.
    pub fn reload_count(&self) -> usize {
        self.state.read().reload_count
    }

    pub fn language_for_name(self: &Arc<Self>, name: &str) -> impl Future<Output = Result<Arc<Language>>> + use<> {
        let language_id = self.state.read().available_languages.find_by_name(name);
        let rx = self.get_or_load_language(language_id);
        async move { rx.await? }
    }

    pub fn language_for_name_or_extension(
        self: &Arc<Self>,
        string: &str,
    ) -> impl Future<Output = Result<Arc<Language>>> {
        let language_id = self.state.read().available_languages.find_by_name_or_extension(string);
        let rx = self.get_or_load_language(language_id);
        async move { rx.await? }
    }

    /// The loaded language the lexer grammar named `grammar` is for: the one
    /// with the grammar's name, or else any it lexes. One that is not loaded
    /// yet starts loading and is there for a later call.
    pub(crate) fn language_for_grammar(self: &Arc<Self>, grammar: &str) -> Option<Arc<Language>> {
        let state = self.state.read();
        let lexes = |name: &str| lexer::grammar(name).is_some_and(|found| found.name() == grammar);
        let named = |name: &str| name.eq_ignore_ascii_case(grammar);
        let loaded = |matches: &dyn Fn(&str) -> bool| {
            state.languages.iter().find(|language| matches(language.config.name.as_ref())).cloned()
        };
        if let Some(language) = loaded(&named).or_else(|| loaded(&lexes)) {
            return Some(language);
        }
        let language_id =
            state.available_languages.find_by(&named).or_else(|| state.available_languages.find_by(&lexes));
        drop(state);
        drop(self.load_language(language_id?));
        None
    }

    pub fn available_language_for_name(self: &Arc<Self>, name: &str) -> Option<AvailableLanguage> {
        let state = self.state.read();
        state.available_languages.find_by_exact_name(name)
    }

    pub fn language_for_file(
        self: &Arc<Self>,
        file: &Arc<dyn File>,
        content: Option<&Rope>,
        cx: &App,
    ) -> Option<LanguageId> {
        let user_file_types = all_language_settings(cx);
        let filename = file.path().file_name().unwrap_or_else(|| file.file_name(cx));
        let paths = [Some(file.full_path(cx)), file.file_system_abs_path(cx)];
        let paths = paths.iter().filter_map(Option::as_deref).collect::<SmallVec<[_; 4]>>();
        self.language_for_file_internal(Some(filename), &paths, content, Some(&user_file_types.file_types))
    }

    pub fn language_for_file_path(self: &Arc<Self>, path: &Path) -> Option<LanguageId> {
        self.language_for_file_internal(path.file_name().and_then(|filename| filename.to_str()), &[path], None, None)
    }

    pub fn load_language_for_file_path<'a>(
        self: &Arc<Self>,
        path: &'a Path,
    ) -> impl Future<Output = Result<Arc<Language>>> + 'a {
        let language = self.language_for_file_path(path);

        let this = Arc::clone(self);
        async move {
            if let Some(language_id) = language {
                this.load_language(language_id).await?
            } else {
                Err(anyhow!(LanguageNotFound))
            }
        }
    }

    #[allow(clippy::type_complexity)]
    fn language_for_file_internal(
        self: &Arc<Self>,
        filename: Option<&str>,
        paths: &[&Path],
        content: Option<&Rope>,
        user_file_types: Option<&FxHashMap<Arc<str>, (GlobSet, Vec<String>)>>,
    ) -> Option<LanguageId> {
        self.state.read().available_languages.find_for_file(filename, paths, content, user_file_types)
    }

    pub fn load_language(self: &Arc<Self>, language_id: LanguageId) -> oneshot::Receiver<Result<Arc<Language>>> {
        let (tx, rx) = oneshot::channel();

        let mut state = self.state.write();

        // If the language is already loaded, resolve with it immediately.
        for loaded_language in &state.languages {
            if loaded_language.id == language_id {
                tx.send(Ok(Arc::clone(loaded_language))).expect("receiver is held locally");
                return rx;
            }
        }

        let Some(available_language) = state.available_languages.get_language(language_id) else {
            tx.send(Err(anyhow!(LanguageNotFound))).ok();
            return rx;
        };

        let (language_name, language_load) = (available_language.name.clone(), Arc::clone(&available_language.load));

        match state.loading_languages.entry(language_id) {
            // If the language is already being loaded, then add this
            // channel to a list that will be sent to when the load completes.
            hash_map::Entry::Occupied(mut entry) => entry.get_mut().push(tx),

            // Otherwise, start loading the language.
            hash_map::Entry::Vacant(entry) => {
                let this = Arc::clone(self);

                self.executor
                    .spawn(async move {
                        let language = async {
                            let loaded_language = (language_load)().await?;
                            anyhow::Ok(
                                Language::new_with_id(language_id, loaded_language.config)
                                    .with_context_provider(loaded_language.context_provider)
                                    .with_manifest(loaded_language.manifest_name),
                            )
                        }
                        .await;

                        let language = language.map(Arc::new);
                        if let Err(error) = &language {
                            log::error!("failed to load language {language_name}:\n{error:?}");
                        }
                        let stale_txs = {
                            let mut state = this.state.write();
                            let is_current = state.available_languages.get_language(language_id).is_some();
                            if is_current {
                                if let Ok(language) = &language {
                                    state.add(Arc::clone(language));
                                }
                                state.mark_language_loaded(language_id);
                                if let Some(txs) = state.loading_languages.remove(&language_id) {
                                    for tx in txs {
                                        tx.send(match &language {
                                            Ok(language) => Ok(Arc::clone(language)),
                                            Err(error) => {
                                                Err(anyhow!("failed to load language {language_name}: {error}"))
                                            }
                                        })
                                        .ok();
                                    }
                                }
                                None
                            } else {
                                let txs = state.loading_languages.remove(&language_id).unwrap_or_default();
                                let replacement_id = state
                                    .available_languages
                                    .find_by_exact_name(language_name.0.as_ref())
                                    .map(|language| language.id());
                                Some((txs, replacement_id))
                            }
                        };
                        if let Some((txs, replacement_id)) = stale_txs
                            && !txs.is_empty()
                        {
                            match replacement_id {
                                Some(replacement_id) => {
                                    let result = match this.load_language(replacement_id).await {
                                        Ok(result) => result,
                                        Err(_) => Err(anyhow!(LanguageNotFound)),
                                    };
                                    match result {
                                        Ok(replacement_language) => {
                                            for tx in txs {
                                                tx.send(Ok(Arc::clone(&replacement_language))).ok();
                                            }
                                        }
                                        Err(error) => {
                                            let message = format!("{error:#}");
                                            for tx in txs {
                                                tx.send(Err(anyhow!(
                                                    "failed to load language {language_name}: {message}"
                                                )))
                                                .ok();
                                            }
                                        }
                                    }
                                }
                                None => {
                                    for tx in txs {
                                        tx.send(Err(anyhow!(LanguageNotFound))).ok();
                                    }
                                }
                            }
                        }
                    })
                    .detach();

                entry.insert(vec![tx]);
            }
        }

        drop(state);
        rx
    }

    fn get_or_load_language(
        self: &Arc<Self>,
        language_id: Option<LanguageId>,
    ) -> oneshot::Receiver<Result<Arc<Language>>> {
        let Some(language_id) = language_id else {
            let (tx, rx) = oneshot::channel();
            tx.send(Err(anyhow!(LanguageNotFound))).ok();
            return rx;
        };

        self.load_language(language_id)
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

impl LanguageRegistryState {
    fn next_language_server_id(&mut self) -> LanguageServerId {
        LanguageServerId(post_inc(&mut self.next_language_server_id))
    }

    fn add(&mut self, language: Arc<Language>) {
        self.languages.push(language);
        self.version += 1;
        self.subscription.send(()).ok();
    }

    /// Mark the given language as having been loaded, so that the
    /// language registry won't try to load it again.
    fn mark_language_loaded(&mut self, id: LanguageId) {
        self.available_languages.mark_loaded(id);
    }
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
