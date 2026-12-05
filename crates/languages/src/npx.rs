use std::ffi::OsString;
use std::sync::Arc;

use language::LspAdapterDelegate;
use lsp::LanguageServerBinary;

/// `bin` on the shell `PATH`, else the latest `packages` via `npx`, which prefers a project
/// install and otherwise downloads into npm's cache on first use.
pub(crate) async fn node_server_binary(
    delegate: &Arc<LspAdapterDelegate>,
    packages: &[&str],
    bin: &str,
    arguments: &[&str],
) -> Option<LanguageServerBinary> {
    let env = delegate.shell_env().await;
    if let Some(path) = delegate.which(bin.as_ref()).await {
        return Some(LanguageServerBinary {
            path,
            env: Some(env),
            arguments: arguments.iter().map(Into::into).collect(),
        });
    }

    npx_binary(delegate, packages, bin, arguments).await
}

/// Runs `bin` from `packages` through `npx`, ignoring any `bin` on the shell `PATH`.
pub(crate) async fn npx_binary(
    delegate: &Arc<LspAdapterDelegate>,
    packages: &[&str],
    bin: &str,
    arguments: &[&str],
) -> Option<LanguageServerBinary> {
    let npx = delegate.which("npx".as_ref()).await?;
    Some(LanguageServerBinary {
        path: npx,
        env: Some(delegate.shell_env().await),
        arguments: npx_arguments(packages, bin, arguments),
    })
}

fn npx_arguments(packages: &[&str], bin: &str, arguments: &[&str]) -> Vec<OsString> {
    let mut args = vec!["--yes".into()];
    for package in packages {
        args.push("--package".into());
        args.push(package.into());
    }
    args.push(bin.into());
    args.extend(arguments.iter().map(Into::into));
    args
}

#[cfg(test)]
mod tests {

    use super::npx_arguments;

    #[test]
    fn runs_bin_from_requested_packages() {
        assert_eq!(
            npx_arguments(&["typescript@^7"], "tsc", &["--lsp", "--stdio"],),
            ["--yes", "--package", "typescript@^7", "tsc", "--lsp", "--stdio"]
        );
    }
}
