use crate::LanguageScope;

/// A class of characters, used for characterizing a run of text.
#[derive(Copy, Clone, Eq, PartialEq, PartialOrd, Ord, Debug)]
pub enum CharKind {
    /// Whitespace.
    Whitespace,
    /// Punctuation.
    Punctuation,
    /// Word.
    Word,
}

/// Context for character classification within a specific scope.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum CharScopeContext {
    /// Treats some punctuation as word characters, like '-' in Tailwind classes or '.' in paths.
    Completion,
    /// Treats e.g. '.' in JSX component names like `<Animated.View>` as part of identifiers.
    LinkedEdit,
}

#[derive(Clone, Default, Debug)]
pub struct CharClassifier {
    scope: Option<LanguageScope>,
    scope_context: Option<CharScopeContext>,
}

impl CharClassifier {
    pub const fn new(scope: Option<LanguageScope>) -> Self {
        Self { scope, scope_context: None }
    }

    pub fn scope_context(self, scope_context: Option<CharScopeContext>) -> Self {
        Self { scope_context, ..self }
    }

    pub fn is_whitespace(&self, c: char) -> bool {
        self.kind(c) == CharKind::Whitespace
    }

    pub fn is_word(&self, c: char) -> bool {
        self.kind(c) == CharKind::Word
    }

    pub fn is_punctuation(&self, c: char) -> bool {
        self.kind(c) == CharKind::Punctuation
    }

    pub fn kind(&self, c: char) -> CharKind {
        if c.is_alphanumeric() || c == '_' {
            return CharKind::Word;
        }

        if let Some(scope) = &self.scope {
            let characters = match self.scope_context {
                Some(CharScopeContext::Completion) => scope.completion_query_characters(),
                Some(CharScopeContext::LinkedEdit) => scope.linked_edit_characters(),
                None => scope.word_characters(),
            };
            if let Some(characters) = characters
                && characters.contains(&c)
            {
                return CharKind::Word;
            }
        }

        if c.is_whitespace() {
            return CharKind::Whitespace;
        }

        CharKind::Punctuation
    }
}

#[cfg(test)]
mod tests {
    use super::CharClassifier;
    use super::CharKind;

    #[test]
    fn kind_without_scope() {
        let classifier = CharClassifier::new(None);
        assert_eq!(classifier.kind('a'), CharKind::Word);
        assert_eq!(classifier.kind('_'), CharKind::Word);
        assert_eq!(classifier.kind(' '), CharKind::Whitespace);
        assert_eq!(classifier.kind('-'), CharKind::Punctuation);
        assert!(classifier.is_word('9'));
        assert!(classifier.is_whitespace('\n'));
        assert!(classifier.is_punctuation('.'));
    }
}
