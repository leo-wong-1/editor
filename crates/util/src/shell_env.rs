use std::env;
use std::io;
use std::os::fd::RawFd;
use std::path::Path;
use std::process;

use anyhow::Context as _;
use anyhow::Result;
use async_macos::command::Command;
use rustc_hash::FxHashMap;
use serde::Deserialize as _;

use crate::shell::ShellKind;

fn parse_env_map_from_noisy_output(output: &str) -> Result<FxHashMap<String, String>> {
    for (position, _) in output.match_indices('{') {
        let candidate = &output[position..];
        let mut deserializer = serde_json::Deserializer::from_str(candidate);
        if let Ok(env_map) = FxHashMap::<String, String>::deserialize(&mut deserializer) {
            return Ok(env_map);
        }
    }
    anyhow::bail!("Failed to find JSON in shell output: {output}")
}

#[expect(clippy::print_stdout, clippy::print_stderr, reason = "CLI output")]
pub fn print_env() {
    let env_vars: FxHashMap<String, String> = env::vars().collect();
    let json = serde_json::to_string_pretty(&env_vars).unwrap_or_else(|err| {
        eprintln!("Error serializing environment variables: {err}");
        process::exit(1);
    });
    println!("{json}");
}

/// Capture all environment variables from the login shell in the given directory.
pub async fn capture(
    shell_path: impl AsRef<Path>,
    args: &[String],
    directory: impl AsRef<Path>,
) -> Result<FxHashMap<String, String>> {
    return capture_unix(shell_path.as_ref(), args, directory.as_ref()).await;
}

/// Parsed before checking the exit status: rc files may run failing commands (e.g. outside a
/// real PTY) even though `ed --printenv` produced valid output on its own fd.
fn parse_env_output(
    env_output: &str,
    status: process::ExitStatus,
    successful_capture_warning: impl FnOnce() -> String,
    failed_capture_error: impl FnOnce() -> String,
) -> Result<FxHashMap<String, String>> {
    match parse_env_map_from_noisy_output(env_output) {
        Ok(env_map) => {
            if !status.success() {
                log::warn!("{}", successful_capture_warning());
            }
            Ok(env_map)
        }
        Err(parse_error) => {
            if !status.success() {
                anyhow::bail!(
                    "{}. Failed to deserialize environment variables from json: {parse_error}. output: {env_output}",
                    failed_capture_error(),
                );
            }

            anyhow::bail!("Failed to deserialize environment variables from json: {parse_error}. output: {env_output}");
        }
    }
}

async fn capture_unix(shell_path: &Path, args: &[String], directory: &Path) -> Result<FxHashMap<String, String>> {
    use gpui_util::new_std_command;

    // Some shells (zsh, old bash) can't use fds above 2 in interactive mode, so use stdin.
    // See: https://github.com/zed-industries/zed/pull/32136#issuecomment-2999645482
    const FD_STDIN: RawFd = 0;

    let shell_kind = ShellKind::new(shell_path);
    let quoted_ed_path = super::get_shell_safe_ed_path(shell_kind)?;

    let mut command_string = String::new();
    let mut command = new_std_command(shell_path);
    command.args(args);

    if shell_kind == ShellKind::Fish {
        // in fish, asdf, direnv attach to the `fish_prompt` event
        command_string.push_str("emit fish_prompt;");
    }
    command.args(["-l", "-i", "-c"]);

    // Prefix with "./" if the path starts with "-" to prevent cd from interpreting it as a flag
    let dir_str = directory.to_string_lossy();
    let dir_str = if dir_str.starts_with('-') { format!("./{dir_str}").into() } else { dir_str };
    let quoted_dir = shell_kind.try_quote(&dir_str).context("unexpected null in directory name")?;

    // cd into the directory, triggering directory specific side-effects (asdf, direnv, etc)
    crate::write_str!(command_string, "cd {};", quoted_dir);
    crate::write_str!(command_string, "{} --printenv >&{}", quoted_ed_path, FD_STDIN);

    command.arg(&command_string);

    super::set_pre_exec_to_start_new_session(&mut command);

    let (env_output, process_output) = spawn_and_read_fd(command, FD_STDIN).await?;
    let env_output = String::from_utf8_lossy(&env_output);

    parse_env_output(
        &env_output,
        process_output.status,
        || {
            format!(
                "login shell exited with {} but environment was captured successfully. stderr: {:?}",
                process_output.status,
                String::from_utf8_lossy(&process_output.stderr),
            )
        },
        || {
            format!(
                "login shell exited with {}. stdout: {:?}, stderr: {:?}",
                process_output.status,
                String::from_utf8_lossy(&process_output.stdout),
                String::from_utf8_lossy(&process_output.stderr),
            )
        },
    )
}

async fn spawn_and_read_fd(command: process::Command, child_fd: RawFd) -> Result<(Vec<u8>, process::Output)> {
    use std::io::Read as _;
    use std::process::Stdio;

    let (mut reader, writer) = io::pipe()?;

    // The env is written to stdin or stdout, so the pipe can be wired up via std's stdio.
    let (stdin, stdout) = match child_fd {
        0 => (Stdio::from(writer), Stdio::piped()),
        1 => (Stdio::null(), Stdio::from(writer)),
        _ => anyhow::bail!("unsupported fd {child_fd} for reading the shell env"),
    };

    // The `Command` (and its copy of the writer) drops at the end of this statement, so
    // `read_to_end` sees EOF once the child exits.
    let process = Command::from(command).stdin(stdin).stdout(stdout).stderr(Stdio::piped()).spawn()?;

    let mut buffer = Vec::new();
    reader.read_to_end(&mut buffer)?;

    Ok((buffer, process.output().await?))
}
