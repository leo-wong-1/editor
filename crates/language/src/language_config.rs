use std::sync::Arc;

use gpui_shared_string::SharedString;
use regex::Regex;
use rustc_hash::FxHashMap;
use rustc_hash::FxHashSet;
use serde::Deserialize;
use serde::Deserializer;
use serde::Serialize;
use serde::Serializer;
use serde::de;

use crate::LanguageName;
use crate::language_settings::SemanticTokenRule;

/// Top-level configuration for a language, typically loaded from a `config.toml`
/// shipped with the editor.
#[derive(Clone, Debug, Deserialize)]
pub struct LanguageConfig {
    /// Human-readable name of the language.
    pub name: LanguageName,
    /// The name of this language for a Markdown code fence block.
    pub code_fence_block_name: Option<Arc<str>>,
    /// The criteria for matching this language to a given file.
    #[serde(flatten)]
    pub matcher: Arc<LanguageMatcher>,
    /// List of bracket types in a language.
    #[serde(default)]
    pub brackets: BracketPairConfig,
    /// If set to true, auto indentation uses last non empty line to determine
    /// the indentation level for a new line.
    pub auto_indent_using_last_non_empty_line: bool,
    /// A regex that is used to determine whether the indentation level should be
    /// increased in the following line.
    #[serde(default, deserialize_with = "deserialize_regex")]
    pub increase_indent_pattern: Option<Regex>,
    /// A line matching any of these patterns goes one indentation level out.
    #[serde(default)]
    pub decrease_indent_patterns: Vec<DecreaseIndentConfig>,
    /// A list of characters that trigger the automatic insertion of a closing
    /// bracket when they immediately precede the point where an opening
    /// bracket is inserted.
    #[serde(default)]
    pub autoclose_before: String,
    /// A line comment string that is inserted in e.g. `toggle comments` action.
    /// A language can have multiple flavours of line comments. All of the provided line comments are
    /// used for comment continuations on the next line, but only the first one is used for Editor::ToggleComments.
    #[serde(default)]
    pub line_comments: Vec<Arc<str>>,
    /// Delimiters and configuration for recognizing and formatting block comments.
    #[serde(default)]
    pub block_comment: Option<BlockCommentConfig>,
    /// Delimiters and configuration for recognizing and formatting documentation comments.
    #[serde(default)]
    pub documentation_comment: Option<BlockCommentConfig>,
    /// List markers that are inserted unchanged on newline (e.g., `- `, `* `, `+ `).
    #[serde(default)]
    pub unordered_list: Vec<Arc<str>>,
    /// Configuration for ordered lists with auto-incrementing numbers on newline (e.g., `1. ` becomes `2. `).
    #[serde(default)]
    pub ordered_list: Vec<OrderedListConfig>,
    /// Configuration for task lists where multiple markers map to a single continuation prefix (e.g., `- [x] ` continues as `- [ ] `).
    #[serde(default)]
    pub task_list: Option<TaskListConfig>,
    /// A list of additional regex patterns that should be treated as prefixes
    /// for creating boundaries during rewrapping, ensuring content from one
    /// prefixed section doesn't merge with another (e.g., markdown list items).
    /// By default, ed treats as paragraph and comment prefixes as boundaries.
    #[serde(default, deserialize_with = "deserialize_regex_vec")]
    pub rewrap_prefixes: Vec<Regex>,
    #[serde(default)]
    pub overrides: FxHashMap<String, LanguageConfigOverride>,
    /// A list of characters that ed should treat as word characters for the
    /// purpose of features that operate on word boundaries, like 'move to next word end'
    /// or a whole-word search in buffer search.
    #[serde(default)]
    pub word_characters: FxHashSet<char>,
    /// When set, selections can be wrapped using prefix/suffix pairs on both sides.
    #[serde(default)]
    pub wrap_characters: Option<WrapCharactersConfig>,
    /// Whether typing the `>` of an opening tag inserts its closing tag.
    #[serde(default)]
    pub jsx_tag_auto_close: bool,
    /// A list of characters that ed should treat as word characters for completion queries.
    #[serde(default)]
    pub completion_query_characters: FxHashSet<char>,
    /// A list of characters that ed should treat as word characters for linked edit operations.
    #[serde(default)]
    pub linked_edit_characters: FxHashSet<char>,
    /// How this language's LSP semantic tokens are styled; an earlier rule wins. Tokens are
    /// only requested for languages that have rules.
    #[serde(default)]
    pub semantic_token_rules: Vec<SemanticTokenRule>,
}

impl LanguageConfig {
    #[inline(never)]
    pub fn from_toml(config: &str) -> Result<Self, toml::de::Error> {
        toml::from_str::<Self>(config)
    }
}

impl Default for LanguageConfig {
    fn default() -> Self {
        Self {
            name: LanguageName::new_static(""),
            code_fence_block_name: None,
            matcher: Arc::default(),
            brackets: BracketPairConfig::default(),
            auto_indent_using_last_non_empty_line: true,
            increase_indent_pattern: None,
            decrease_indent_patterns: Vec::new(),
            autoclose_before: String::new(),
            line_comments: Vec::new(),
            block_comment: None,
            documentation_comment: None,
            unordered_list: Vec::new(),
            ordered_list: Vec::new(),
            task_list: None,
            rewrap_prefixes: Vec::new(),
            overrides: FxHashMap::default(),
            word_characters: FxHashSet::default(),
            wrap_characters: None,
            jsx_tag_auto_close: false,
            completion_query_characters: FxHashSet::default(),
            linked_edit_characters: FxHashSet::default(),
            semantic_token_rules: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Default)]
pub struct DecreaseIndentConfig {
    #[serde(default, deserialize_with = "deserialize_regex")]
    pub(crate) pattern: Option<Regex>,
}

/// Configuration for continuing ordered lists with auto-incrementing numbers.
#[derive(Clone, Debug, Deserialize)]
pub struct OrderedListConfig {
    /// A regex pattern with a capture group for the number portion (e.g., `(\\d+)\\. `).
    pub pattern: String,
    /// A format string where `{1}` is replaced with the incremented number (e.g., `{1}. `).
    pub format: String,
}

/// Configuration for continuing task lists on newline.
#[derive(Clone, Debug, Deserialize)]
pub struct TaskListConfig {
    /// The list markers to match (e.g., `- [ ] `, `- [x] `).
    pub prefixes: Vec<Arc<str>>,
    /// The marker to insert when continuing the list on a new line (e.g., `- [ ] `).
    pub continuation: Arc<str>,
}

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct LanguageMatcher {
    /// Given a list of `LanguageConfig`'s, the language of a file can be determined based on the path extension matching any of the `path_suffixes`.
    #[serde(default)]
    pub path_suffixes: Vec<SharedString>,
    /// A regex pattern that determines whether the language should be assigned to a file or not.
    #[serde(default, serialize_with = "serialize_regex", deserialize_with = "deserialize_regex")]
    pub(crate) first_line_pattern: Option<Regex>,
}

impl Ord for LanguageMatcher {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.path_suffixes.cmp(&other.path_suffixes).then_with(|| {
            self.first_line_pattern
                .as_ref()
                .map(Regex::as_str)
                .cmp(&other.first_line_pattern.as_ref().map(Regex::as_str))
        })
    }
}

impl PartialOrd for LanguageMatcher {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Eq for LanguageMatcher {}

impl PartialEq for LanguageMatcher {
    fn eq(&self, other: &Self) -> bool {
        self.path_suffixes == other.path_suffixes
            && self.first_line_pattern.as_ref().map(Regex::as_str)
                == other.first_line_pattern.as_ref().map(Regex::as_str)
    }
}

/// The configuration for block comments for this language.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct BlockCommentConfig {
    /// A start tag of block comment.
    pub start: Arc<str>,
    /// A end tag of block comment.
    pub end: Arc<str>,
    /// A character to add as a prefix when a new line is added to a block comment.
    pub prefix: Arc<str>,
    /// A indent to add for prefix and end line upon new line.
    pub tab_size: u32,
}

#[derive(Clone, Deserialize, Default, Debug)]
pub struct LanguageConfigOverride {
    #[serde(default)]
    pub(crate) line_comments: Override<Vec<Arc<str>>>,
    #[serde(default)]
    pub(crate) block_comment: Override<BlockCommentConfig>,
    #[serde(skip)]
    pub(crate) disabled_bracket_ixs: Vec<u16>,
    #[serde(default)]
    pub(crate) word_characters: Override<FxHashSet<char>>,
    #[serde(default)]
    pub(crate) completion_query_characters: Override<FxHashSet<char>>,
    #[serde(default)]
    pub(crate) linked_edit_characters: Override<FxHashSet<char>>,
    #[serde(default)]
    pub(crate) prefer_label_for_snippet: Option<bool>,
}

#[derive(Clone, Deserialize, Debug, Serialize)]
#[serde(untagged)]
pub(crate) enum Override<T> {
    Remove { remove: bool },
    Set(T),
}

impl<T> Default for Override<T> {
    fn default() -> Self {
        Override::Remove { remove: false }
    }
}

impl<T> Override<T> {
    pub(crate) const fn as_option<'a>(this: Option<&'a Self>, original: Option<&'a T>) -> Option<&'a T> {
        match this {
            Some(Self::Set(value)) => Some(value),
            Some(Self::Remove { remove: true }) => None,
            Some(Self::Remove { remove: false }) | None => original,
        }
    }
}

/// Configuration of handling bracket pairs for a given language.
///
/// This struct includes settings for defining which pairs of characters are considered brackets and
/// also specifies any language-specific scopes where these pairs should be ignored for bracket matching purposes.
#[derive(Clone, Debug, Default)]
pub struct BracketPairConfig {
    /// A list of character pairs that should be treated as brackets in the context of a given language.
    pub(crate) pairs: Vec<BracketPair>,
    /// A list of scopes (`string`, `comment`) for which a given bracket should not be active.
    /// N-th entry in `[Self::disabled_scopes_by_bracket_ix]` contains a list of disabled scopes for an n-th entry in `[Self::pairs]`.
    pub(crate) disabled_scopes_by_bracket_ix: Vec<Vec<String>>,
}

#[derive(Deserialize)]
struct BracketPairContent {
    #[serde(flatten)]
    bracket_pair: BracketPair,
    #[serde(default)]
    not_in: Vec<String>,
}

impl<'de> Deserialize<'de> for BracketPairConfig {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let result = Vec::<BracketPairContent>::deserialize(deserializer)?;
        let (brackets, disabled_scopes_by_bracket_ix) =
            result.into_iter().map(|entry| (entry.bracket_pair, entry.not_in)).unzip();

        Ok(BracketPairConfig { pairs: brackets, disabled_scopes_by_bracket_ix })
    }
}

/// Describes a single bracket pair and how an editor should react to e.g. inserting
/// an opening bracket or to a newline character insertion in between `start` and `end` characters.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct BracketPair {
    /// Starting substring for a bracket.
    pub start: String,
    /// Ending substring for a bracket.
    pub end: String,
    /// True if `end` should be automatically inserted right after `start` characters.
    pub close: bool,
    /// True if selected text should be surrounded by `start` and `end` characters.
    pub surround: bool,
    /// True if an extra newline should be inserted while the cursor is in the middle
    /// of that bracket pair.
    pub newline: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct WrapCharactersConfig {
    /// Opening token split into a prefix and suffix. The first caret goes
    /// after the prefix (i.e., between prefix and suffix).
    pub start_prefix: String,
    pub start_suffix: String,
    /// Closing token split into a prefix and suffix. The second caret goes
    /// after the prefix (i.e., between prefix and suffix).
    pub end_prefix: String,
    pub end_suffix: String,
}

fn deserialize_regex<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Regex>, D::Error> {
    let source = Option::<String>::deserialize(d)?;
    if let Some(source) = source { Ok(Some(Regex::new(&source).map_err(de::Error::custom)?)) } else { Ok(None) }
}

#[expect(clippy::ref_option, reason = "serde serialize_with passes &Option<T>")]
fn serialize_regex<S>(regex: &Option<Regex>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match regex {
        Some(regex) => serializer.serialize_str(regex.as_str()),
        None => serializer.serialize_none(),
    }
}

fn deserialize_regex_vec<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Regex>, D::Error> {
    let sources = Vec::<String>::deserialize(d)?;
    sources.into_iter().map(|source| Regex::new(&source)).collect::<Result<_, _>>().map_err(de::Error::custom)
}

#[cfg(test)]
mod tests {
    use super::LanguageConfig;
    use crate::language_settings::SemanticTokenColorOverride;

    #[test]
    fn from_toml_reads_semantic_token_rules_in_order() {
        let config = LanguageConfig::from_toml(
            r##"
            name = "Test"
            auto_indent_using_last_non_empty_line = true
            semantic_token_rules = [
                { token_type = "variable", token_modifiers = ["mutable"], underline = true },
                { token_modifiers = ["unsafe"], foreground_color = "#d08770ff" },
                { token_type = "enum", style = ["enum", "type"] },
            ]
            "##,
        )
        .unwrap();
        let [mutable, unsafe_, enum_] = config.semantic_token_rules.as_slice() else { panic!("three rules") };
        assert_eq!(mutable.token_type.as_deref(), Some("variable"));
        assert_eq!(mutable.token_modifiers, ["mutable"]);
        assert_eq!(mutable.underline, Some(SemanticTokenColorOverride::InheritForeground(true)));
        assert_eq!(unsafe_.token_type, None);
        assert!(unsafe_.foreground_color.is_some());
        assert_eq!(enum_.style, ["enum", "type"]);

        assert!(
            LanguageConfig::from_toml("name = \"Test\"\nauto_indent_using_last_non_empty_line = true")
                .unwrap()
                .semantic_token_rules
                .is_empty()
        );
    }

    #[test]
    fn from_toml_reads_comments_and_indent_patterns() {
        let config = LanguageConfig::from_toml(
            r#"
            name = "Test"
            auto_indent_using_last_non_empty_line = false
            path_suffixes = ["t"]
            block_comment = { start = "/*", prefix = "* ", end = "*/", tab_size = 1 }
            increase_indent_pattern = ":\\s*$"
            decrease_indent_patterns = [{ pattern = "^\\s*else\\b" }]
            "#,
        )
        .unwrap();
        assert_eq!(config.name.as_ref(), "Test");
        assert_eq!(config.matcher.path_suffixes, ["t"]);
        let comment = config.block_comment.unwrap();
        assert_eq!((&*comment.start, &*comment.prefix, &*comment.end, comment.tab_size), ("/*", "* ", "*/", 1));
        assert!(config.increase_indent_pattern.unwrap().is_match("if x:"));
        assert!(config.decrease_indent_patterns[0].pattern.as_ref().unwrap().is_match("  else:"));
        assert!(config.documentation_comment.is_none());
    }

    #[test]
    fn from_toml_rejects_removed_block_comment_pair() {
        let config = "name = \"Test\"\nauto_indent_using_last_non_empty_line = true\nblock_comment = [\"/*\", \"*/\"]";
        LanguageConfig::from_toml(config).unwrap_err();
    }
}
