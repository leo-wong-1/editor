use std::num::NonZeroU32;
use std::sync::Arc;

use gpui::App;
use gpui::Task;
use language::ContextProvider;
use language::FoundRunnable;
use language::RunContext;
use language::language_settings::Formatter;
use language::language_settings::LanguageSettings;
use language::language_settings::RewrapBehavior;
use language::language_settings::WordsCompletionMode;
use rustc_hash::FxHashMap;
use task::SpawnInTerminal;

use crate::LanguageDef;
use crate::lines;

/// Environment variable carrying a code block's text into the shell that runs it.
/// Passing it through the environment keeps the user's shell from re-parsing the code.
const CODE_BLOCK_ENV: &str = "CODE_BLOCK";

/// Runnable tag and the shell that runs that block.
const SHELL_BLOCKS: [(&str, &str); 4] =
    [("markdown-sh", "sh"), ("markdown-bash", "bash"), ("markdown-zsh", "zsh"), ("markdown-fish", "fish")];

struct MarkdownContextProvider;

impl ContextProvider for MarkdownContextProvider {
    fn find_runnables(&self, source: &str) -> Vec<FoundRunnable> {
        shell_blocks(source)
    }

    fn runnables(&self, cx: RunContext, _: &App) -> Task<Vec<SpawnInTerminal>> {
        Task::ready(shell_block_task(&cx).into_iter().collect())
    }
}

/// The fenced code blocks tagged with a shell, at the tag, with their code as `code`.
pub fn shell_blocks(source: &str) -> Vec<FoundRunnable> {
    let mut found = Vec::new();
    // The fence of the open block, where its code starts, and its runnable if it is a shell's.
    let mut open: Option<(&str, usize, Option<FoundRunnable>)> = None;
    for (offset, line) in lines(source) {
        let text = line.trim_start();
        let fence_len = text.len() - text.trim_start_matches(['`', '~']).len();
        let (fence, info) = text.split_at(fence_len);
        match &mut open {
            Some((open_fence, code_start, runnable)) => {
                if fence.starts_with(*open_fence) && info.trim().is_empty() {
                    if let Some(runnable) = runnable.take() {
                        found.push(runnable.capture("code", &source[*code_start..offset]));
                    }
                    open = None;
                }
            }
            None if fence_len >= 3 => {
                let language = info.split_whitespace().next().unwrap_or_default();
                let tag = match language {
                    "sh" | "shell" => Some("markdown-sh"),
                    "bash" => Some("markdown-bash"),
                    "zsh" => Some("markdown-zsh"),
                    "fish" => Some("markdown-fish"),
                    _ => None,
                };
                let at = offset + line.len() - info.trim_start().len();
                let code_start = (offset + line.len() + 1).min(source.len());
                open = Some((fence, code_start, tag.map(|tag| FoundRunnable::new(at, tag))));
            }
            None => {}
        }
    }
    found
}

/// Runs the block's code (the `code` capture) with `shell -c`, from the markdown file's folder.
pub fn shell_block_task(cx: &RunContext) -> Option<SpawnInTerminal> {
    let (_, shell) = SHELL_BLOCKS.iter().find(|(tag, _)| *tag == cx.tag.as_ref())?;
    let code = cx.capture("code")?;
    let task = SpawnInTerminal::new(
        format!("run {shell} code block"),
        *shell,
        vec!["-c".to_owned(), format!("\"${CODE_BLOCK_ENV}\"")],
        cx.dir(),
    );
    Some(SpawnInTerminal { env: FxHashMap::from_iter([(CODE_BLOCK_ENV.to_owned(), code.to_owned())]), ..task })
}

/// Settings for Markdown and Markdown-Inline.
pub(crate) fn settings() -> LanguageSettings {
    LanguageSettings {
        tab_size: NonZeroU32::new(2).expect("non-zero"),
        hard_tabs: false,
        soft_wrap: true,
        preferred_line_length: 300,
        wrap_guides: vec![120],
        formatter: Formatter::Auto,
        code_actions_on_format: FxHashMap::default(),
        remove_trailing_whitespace_on_save: false,
        ensure_final_newline_on_save: true,
        // No markdown language server; outline and breadcrumbs come from the headings.
        lsp_document_symbols: false,
        allow_rewrap: RewrapBehavior::Anywhere,
        use_on_type_format: false,
        auto_indent_on_paste: false,
        word_completions: WordsCompletionMode::Disabled,
    }
}

pub(crate) fn languages() -> Vec<LanguageDef> {
    vec![LanguageDef {
        context: Some(Arc::new(MarkdownContextProvider)),
        file_types: &[".rules", ".cursorrules", ".windsurfrules", ".clinerules"],
        ..LanguageDef::new("markdown", settings())
    }]
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use language::RunContext;

    use crate::markdown::shell_block_task;

    #[test]
    fn shell_block_task_runs_code_from_env() {
        let cx = RunContext {
            tag: "markdown-fish".into(),
            captures: rustc_hash::FxHashMap::from_iter([("code".to_owned(), "echo 'a' \"$HOME\"\n".to_owned())]),
            file: PathBuf::from("/notes/a.md"),
            ..RunContext::default()
        };
        let task = shell_block_task(&cx).unwrap();
        assert_eq!(task.full_label, "run fish code block");
        assert_eq!(task.command.as_deref(), Some("fish"));
        assert_eq!(task.args, ["-c", "\"$CODE_BLOCK\""]);
        assert_eq!(task.env.get("CODE_BLOCK").map(String::as_str), Some("echo 'a' \"$HOME\"\n"));
        assert_eq!(task.cwd, Some(PathBuf::from("/notes")));

        for tag in ["markdown-sh", "markdown-bash", "markdown-zsh"] {
            let shell = tag.trim_start_matches("markdown-");
            let task = shell_block_task(&RunContext { tag: tag.into(), ..cx.clone() }).unwrap();
            assert_eq!(task.command.as_deref(), Some(shell));
        }
        assert!(shell_block_task(&RunContext { tag: "markdown-python".into(), ..cx.clone() }).is_none());
        assert!(shell_block_task(&RunContext { captures: rustc_hash::FxHashMap::default(), ..cx }).is_none());
    }

    #[test]
    fn shell_blocks_carry_their_code_and_skip_other_fences() {
        let source = "# T\n```rust\n```sh\n```\n~~~ shell extra\nls\npwd\n~~~\n```bash\necho\n";
        let found = super::shell_blocks(source);
        // An unclosed block is not offered.
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].tags[0].0.as_ref(), "markdown-sh");
        assert_eq!(&source[found[0].offset..found[0].offset + 5], "shell");
        assert_eq!(found[0].captures["code"], "ls\npwd\n");
    }
}
