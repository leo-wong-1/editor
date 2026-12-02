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

/// The buffer's language and the lexer grammar that highlights it.
pub(crate) fn status(language: Option<&str>, syntax: Option<&str>) -> String {
    let language = language.unwrap_or("no language");
    match syntax {
        Some(syntax) => format!("{language} ({syntax} grammar)"),
        None => format!("{language} (not highlighted)"),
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
    fn status_names_the_grammar() {
        assert_eq!(status(Some("Rust"), Some("rust")), "Rust (rust grammar)");
        assert_eq!(status(None, Some("c")), "no language (c grammar)");
        assert_eq!(status(Some("Plain Text"), None), "Plain Text (not highlighted)");
    }
}
