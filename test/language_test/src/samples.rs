//! The sample files and how they are labelled.

use std::path::Path;
use std::path::PathBuf;

pub(crate) fn assets() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("assets")
}

/// The files in `assets/`, by name.
pub(crate) fn list() -> Vec<PathBuf> {
    let mut samples = std::fs::read_dir(assets())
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

/// The buffer's language and what highlights it: the lexer grammar, then the running
/// language servers and whether their semantic tokens are applied.
pub(crate) fn status(
    language: Option<&str>,
    syntax: Option<&str>,
    servers: &[String],
    semantic_tokens: bool,
) -> String {
    let language = language.unwrap_or("no language");
    let mut parts = Vec::new();
    match syntax {
        Some(syntax) => parts.push(format!("{syntax} grammar")),
        None => parts.push("not highlighted".to_owned()),
    }
    parts.extend(servers.iter().cloned());
    if semantic_tokens {
        parts.push("semantic tokens".to_owned());
    }
    format!("{language} ({})", parts.join(", "))
}

/// The row a screenshot scrolls to the top, from its 1-based line argument.
pub(crate) fn top_row(line: &str) -> Option<u32> {
    line.parse::<u32>().ok()?.checked_sub(1)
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
    fn top_row_is_the_line_before() {
        assert_eq!(top_row("30"), Some(29));
        assert_eq!(top_row("1"), Some(0));
        assert_eq!(top_row("0"), None);
        assert_eq!(top_row("x"), None);
    }

    #[test]
    fn assets_holds_the_samples() {
        assert!(list().iter().all(|path| path.parent() == Some(assets().as_path())));
    }

    #[test]
    fn status_names_the_grammar() {
        assert_eq!(status(Some("Rust"), Some("rust"), &[], false), "Rust (rust grammar)");
        assert_eq!(status(None, Some("c"), &[], false), "no language (c grammar)");
        assert_eq!(status(Some("Plain Text"), None, &[], false), "Plain Text (not highlighted)");
    }

    #[test]
    fn status_names_the_servers_and_semantic_tokens() {
        let servers = ["biome".to_owned(), "tsgo".to_owned()];
        assert_eq!(
            status(Some("TypeScript"), Some("typescript"), &servers, false),
            "TypeScript (typescript grammar, biome, tsgo)"
        );
        assert_eq!(
            status(Some("Rust"), Some("rust"), &["rust-analyzer".to_owned()], true),
            "Rust (rust grammar, rust-analyzer, semantic tokens)"
        );
    }
}
