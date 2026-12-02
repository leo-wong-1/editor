//! Runs a language's runnable scanner over a fixture in `assets/`, the folder that
//! stands in for the worktree root.

use std::path::Path;
use std::path::PathBuf;

use language::FoundRunnable;
use language::RunContext;

pub fn assets() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/assets"))
}

/// The runnable scanner of the language whose fixtures are in `assets/<dir>`.
fn scanner(dir: &str) -> fn(&str) -> Vec<FoundRunnable> {
    match dir {
        "bash" => languages::bash::bash_runnables,
        "go" => languages::go::go_runnables,
        "json" => languages::json::manifest_scripts,
        "markdown" => languages::markdown::shell_blocks,
        "python" => languages::python::python_runnables,
        "ts" => languages::typescript::js_test_runnables,
        _ => panic!("no scanner for {dir}"),
    }
}

/// What its language finds in the fixture at `file` (relative to `assets/`): each
/// runnable's row and one `RunContext` per tag, as the editor builds them.
pub fn runnable_contexts(file: &str) -> Vec<(usize, RunContext)> {
    let scan = scanner(file.split('/').next().unwrap_or_default());
    let path = assets().join(file);
    let source = std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
    let mut result = Vec::new();
    for found in scan(&source) {
        let row = source[..found.offset].matches('\n').count();
        for tag in &found.tags {
            let context = RunContext {
                tag: tag.0.clone(),
                captures: found.captures.clone(),
                file: path.clone(),
                worktree_root: Some(assets()),
                symbol: found.symbol.clone(),
            };
            result.push((row, context));
        }
    }
    result
}

/// `path` relative to `assets/`, `.` for `assets/` itself.
pub fn relative(path: &Path) -> String {
    match path.strip_prefix(assets()) {
        Ok(relative) if relative.as_os_str().is_empty() => ".".to_owned(),
        Ok(relative) => relative.display().to_string(),
        Err(_) => path.display().to_string(),
    }
}
