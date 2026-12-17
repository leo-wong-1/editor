use std::num::NonZeroU32;

use language::language_settings::Formatter;
use language::language_settings::LanguageSettings;
use language::language_settings::WordsCompletionMode;
use rustc_hash::FxHashMap;

use crate::LanguageDef;

/// Settings for Fish.
fn settings() -> LanguageSettings {
    LanguageSettings {
        tab_size: NonZeroU32::new(4).expect("non-zero"),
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

pub(crate) fn languages() -> Vec<LanguageDef> {
    vec![LanguageDef::new(include_str!("../config/fish.toml"), settings())]
}

#[cfg(test)]
mod tests {
    #[test]
    fn fish_indents_after_block_openers() {
        let pattern = include_str!("../config/fish.toml")
            .lines()
            .find_map(|line| line.strip_prefix("increase_indent_pattern = '")?.strip_suffix('\''))
            .unwrap();
        let increase = regex::Regex::new(pattern).unwrap();
        for line in
            ["function f --argument a", "    if test -n $x", "else if true", "switch $x", "case '*.rs'", "begin"]
        {
            assert!(increase.is_match(line), "{line}");
        }
        for line in ["if true; echo; end", "echo if", "set x 1", "end"] {
            assert!(!increase.is_match(line), "{line}");
        }
        assert_eq!(super::languages().len(), 1);
    }
}
