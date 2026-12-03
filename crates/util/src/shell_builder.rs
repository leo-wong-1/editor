use crate::shell::Shell;
use crate::shell::ShellKind;
use crate::shell::get_system_shell;

/// ShellBuilder is used to turn a user-requested task into a
/// program that can be executed by the shell.
pub struct ShellBuilder {
    /// The shell to run.
    program: String,
    args: Vec<String>,
    kind: ShellKind,
}

impl ShellBuilder {
    /// Create a new ShellBuilder as configured.
    pub fn new(shell: &Shell) -> Self {
        let (program, args) = match shell {
            Shell::System => (get_system_shell(), Vec::new()),
            Shell::Program(shell) => (shell.clone(), Vec::new()),
            Shell::WithArguments { program, args, .. } => (program.clone(), args.clone()),
        };

        let kind = ShellKind::new(&program);
        Self { program, args, kind }
    }

    /// Returns the label to show in the terminal tab.
    pub fn command_label(&self, command_to_use_in_label: &str) -> String {
        if command_to_use_in_label.trim().is_empty() {
            self.program.clone()
        } else {
            format!("{} -i -c '{command_to_use_in_label}'", self.program)
        }
    }

    // This should not exist, but our task infra is broken beyond repair right now
    #[doc(hidden)]
    pub fn build_no_quote(mut self, task_command: Option<String>, task_args: &[String]) -> (String, Vec<String>) {
        if let Some(task_command) = task_command {
            let combined_command = task_args.iter().fold(task_command, |mut command, arg| {
                command.push(' ');
                command.push_str(arg);
                command
            });
            self.args.extend(self.kind.args_for_shell(true, combined_command));
        }

        (self.program, self.args)
    }
}

#[cfg(test)]
mod tests {
    use super::Shell;
    use super::ShellBuilder;

    #[test]
    fn build_no_quote_joins_args() {
        let builder = ShellBuilder::new(&Shell::Program("/bin/zsh".into()));
        assert_eq!(builder.command_label("echo"), "/bin/zsh -i -c 'echo'");
        let (program, args) = builder.build_no_quote(Some("echo".to_owned()), &["a b".to_owned()]);
        assert_eq!(program, "/bin/zsh");
        assert_eq!(args, ["-i", "-c", "echo a b"]);
    }
}
