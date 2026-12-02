// language_core: language configuration, LSP adapter traits and highlight mapping.

pub mod highlight_map;
mod language_config;

pub use highlight_map::CaptureId;
pub use highlight_map::HighlightId;
pub use highlight_map::HighlightMap;
pub use language_config::BlockCommentConfig;
pub use language_config::BracketPair;
pub use language_config::BracketPairConfig;
pub use language_config::DecreaseIndentConfig;
pub use language_config::LanguageConfig;
pub use language_config::LanguageConfigOverride;
pub use language_config::LanguageMatcher;
pub use language_config::OrderedListConfig;
pub use language_config::Override;
pub use language_config::TaskListConfig;
pub use language_config::WrapCharactersConfig;

mod code_label;
mod language_name;
mod lsp_adapter;
mod manifest;

pub use code_label::CodeLabel;
pub use code_label::CodeLabelBuilder;
pub use code_label::Symbol;
pub use code_label::SymbolKind;
pub use language_name::LanguageId;
pub use language_name::LanguageName;
pub use lsp_adapter::BinaryStatus;
pub use lsp_adapter::LanguageServerStatusUpdate;
pub use lsp_adapter::ServerHealth;
pub use manifest::ManifestName;
