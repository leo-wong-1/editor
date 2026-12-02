//! The sample files and how they are labelled.

use std::path::Path;
use std::path::PathBuf;

/// The files in `assets/`, by name.
pub(crate) fn list() -> Vec<PathBuf> {
    let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let mut samples = std::fs::read_dir(assets)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.is_file())
        .collect::<Vec<_>>();
    samples.sort();
    samples
}

pub(crate) fn name(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// What highlights a buffer: the fallback syntax wins over a language without a grammar.
pub(crate) fn status(language: Option<&str>, fallback_syntax: Option<&str>) -> String {
    match (fallback_syntax, language) {
        (Some(syntax), _) => format!("{syntax} (fallback)"),
        (None, Some(language)) => format!("{language} (tree-sitter)"),
        (None, None) => "not highlighted".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_is_sorted_and_names_are_file_names() {
        let samples = list();
        assert!(!samples.is_empty());
        assert!(samples.is_sorted());
        assert!(samples.iter().all(|path| !name(path).contains('/')));
        assert_eq!(name(Path::new("/a/b/sample.rs")), "sample.rs");
    }

    #[test]
    fn status_names_the_highlighter() {
        assert_eq!(status(Some("Rust"), None), "Rust (tree-sitter)");
        assert_eq!(status(Some("Plain Text"), Some("lua")), "lua (fallback)");
        assert_eq!(status(None, Some("c")), "c (fallback)");
        assert_eq!(status(None, None), "not highlighted");
    }
}
