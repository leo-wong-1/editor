use std::env;
use std::ffi::CStr;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::RawFd;
use std::path::Path;
use std::process;
use std::ptr;

use async_macos::command::Command;
use exception::Exception;
use exception::exception;
use rustc_hash::FxHashMap;
use serde::Deserialize as _;

use crate::ShellKind;
use crate::get_system_shell;

fn parse_env_map_from_noisy_output(output: &str) -> Result<FxHashMap<String, String>, Exception> {
    for (position, _) in output.match_indices('{') {
        let candidate = &output[position..];
        let mut deserializer = serde_json::Deserializer::from_str(candidate);
        if let Ok(env_map) = FxHashMap::<String, String>::deserialize(&mut deserializer) {
            return Ok(env_map);
        }
    }
    Err(exception!(format!("Failed to find JSON in shell output: {output}")))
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

pub async fn load_login_shell_environment() -> Result<(), Exception> {
    if let Err(error) = load_shell_from_passwd() {
        log::error!("{error:#}");
    }

    // `cd` into `$HOME` so tools hooking `cd` (direnv, asdf, mise) adjust the env as a
    // shell spawned there would have it.
    for (name, value) in capture(get_system_shell(), &[], path::home_dir())
        .await
        .map_err(|error| exception!(format!("capturing environment with {:?}", get_system_shell()), source = error))?
    {
        // The capture shell increments SHLVL; propagating it would make spawned terminals
        // start at 2 instead of 1.
        if name == "SHLVL" {
            continue;
        }
        unsafe {
            env::set_var(&name, &value);
        }
    }

    log::info!(
        "set environment variables from shell:{}, path:{}",
        env::var("SHELL").unwrap_or_default(),
        env::var("PATH").unwrap_or_default(),
    );

    Ok(())
}

fn load_shell_from_passwd() -> Result<(), Exception> {
    let buflen = match unsafe { libc::sysconf(libc::_SC_GETPW_R_SIZE_MAX) } {
        n if n < 0 => 1024,
        n => n as usize,
    };
    let mut buffer = Vec::<libc::c_char>::with_capacity(buflen);

    let mut pwd: MaybeUninit<libc::passwd> = MaybeUninit::uninit();
    let mut result: *mut libc::passwd = ptr::null_mut();

    let uid = unsafe { libc::getuid() };
    let status = unsafe { libc::getpwuid_r(uid, pwd.as_mut_ptr(), buffer.as_mut_ptr(), buflen, &raw mut result) };
    if !(!result.is_null()) {
        return Err(exception!(format!("passwd entry for uid {uid} not found")));
    }

    // SAFETY: If `getpwuid_r` doesn't error, we have the entry here.
    let entry = unsafe { pwd.assume_init() };

    if !(status == 0) {
        return Err(exception!(format!("call to getpwuid_r failed. uid: {uid}, status: {status}")));
    }
    if !(entry.pw_uid == uid) {
        return Err(exception!(format!(
            "passwd entry has different uid ({}) than getuid ({}) returned",
            entry.pw_uid, uid
        )));
    }

    let shell = unsafe { CStr::from_ptr(entry.pw_shell).to_str().expect("shell path is utf-8") };
    let should_set_shell =
        env::var("SHELL").map_or(true, |shell_env| shell_env != shell && !Path::new(&shell_env).exists());

    if should_set_shell {
        log::info!("updating SHELL environment variable to value from passwd entry: {shell:?}");
        unsafe {
            env::set_var("SHELL", shell);
        }
    }

    Ok(())
}

/// Returns a shell escaped path for the current ed executable.
fn get_shell_safe_ed_path(shell_kind: ShellKind) -> Result<String, Exception> {
    let ed_path = env::current_exe()
        .map_err(|error| exception!("Failed to determine current ed executable path.", source = error))?;
    let ed_path = ed_path.to_str().ok_or_else(|| exception!("ed executable path contains invalid UTF-8"))?;
    shell_kind
        .try_quote(ed_path)
        .map(String::from)
        .ok_or_else(|| exception!("Failed to shell-escape ed executable path."))
}

/// Capture all environment variables from the login shell in the given directory.
pub async fn capture(
    shell_path: impl AsRef<Path>,
    args: &[String],
    directory: impl AsRef<Path>,
) -> Result<FxHashMap<String, String>, Exception> {
    return capture_unix(shell_path.as_ref(), args, directory.as_ref()).await;
}

/// Parsed before checking the exit status: rc files may run failing commands (e.g. outside a
/// real PTY) even though `ed --printenv` produced valid output on its own fd.
fn parse_env_output(
    env_output: &str,
    status: process::ExitStatus,
    successful_capture_warning: impl FnOnce() -> String,
    failed_capture_error: impl FnOnce() -> String,
) -> Result<FxHashMap<String, String>, Exception> {
    match parse_env_map_from_noisy_output(env_output) {
        Ok(env_map) => {
            if !status.success() {
                log::warn!("{}", successful_capture_warning());
            }
            Ok(env_map)
        }
        Err(parse_error) => {
            if !status.success() {
                return Err(exception!(format!(
                    "{}. Failed to deserialize environment variables from json: {parse_error}. output: {env_output}",
                    failed_capture_error()
                )));
            }

            Err(exception!(format!(
                "Failed to deserialize environment variables from json: {parse_error}. output: {env_output}"
            )))
        }
    }
}

async fn capture_unix(
    shell_path: &Path,
    args: &[String],
    directory: &Path,
) -> Result<FxHashMap<String, String>, Exception> {
    // Some shells (zsh, old bash) can't use fds above 2 in interactive mode, so use stdin.
    // See: https://github.com/zed-industries/zed/pull/32136#issuecomment-2999645482
    const FD_STDIN: RawFd = 0;

    let shell_kind = ShellKind::new(shell_path);
    let quoted_ed_path = get_shell_safe_ed_path(shell_kind)?;

    let mut command_string = String::new();
    let mut command = process::Command::new(shell_path);
    command.args(args);

    if shell_kind == ShellKind::Fish {
        // in fish, asdf, direnv attach to the `fish_prompt` event
        command_string.push_str("emit fish_prompt;");
    }
    command.args(["-l", "-i", "-c"]);

    // Prefix with "./" if the path starts with "-" to prevent cd from interpreting it as a flag
    let dir_str = directory.to_string_lossy();
    let dir_str = if dir_str.starts_with('-') { format!("./{dir_str}").into() } else { dir_str };
    let quoted_dir = shell_kind.try_quote(&dir_str).ok_or_else(|| exception!("unexpected null in directory name"))?;

    // cd into the directory, triggering directory specific side-effects (asdf, direnv, etc)
    util::write_str!(command_string, "cd {};", quoted_dir);
    util::write_str!(command_string, "{} --printenv >&{}", quoted_ed_path, FD_STDIN);

    command.arg(&command_string);

    crate::set_pre_exec_to_start_new_session(&mut command);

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

async fn spawn_and_read_fd(
    command: process::Command,
    child_fd: RawFd,
) -> Result<(Vec<u8>, process::Output), Exception> {
    use std::io::Read as _;
    use std::process::Stdio;

    let (mut reader, writer) = io::pipe()?;

    // The env is written to stdin or stdout, so the pipe can be wired up via std's stdio.
    let (stdin, stdout) = match child_fd {
        0 => (Stdio::from(writer), Stdio::piped()),
        1 => (Stdio::null(), Stdio::from(writer)),
        _ => return Err(exception!(format!("unsupported fd {child_fd} for reading the shell env"))),
    };

    // The `Command` (and its copy of the writer) drops at the end of this statement, so
    // `read_to_end` sees EOF once the child exits.
    let process = Command::from(command).stdin(stdin).stdout(stdout).stderr(Stdio::piped()).spawn()?;

    let mut buffer = Vec::new();
    reader.read_to_end(&mut buffer)?;

    Ok((buffer, process.output().await?))
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::os::unix::process::ExitStatusExt as _;
    use std::process::ExitStatus;

    use super::ShellKind;
    use super::get_shell_safe_ed_path;
    use super::parse_env_output;

    #[test]
    fn shell_safe_ed_path_quotes_current_exe() {
        let exe = env::current_exe().unwrap();
        let quoted = get_shell_safe_ed_path(ShellKind::Posix).unwrap();
        assert_eq!(shlex::split(&quoted).unwrap(), [exe.to_str().unwrap()]);
    }

    #[test]
    fn parse_env_output_skips_noise() {
        let output = "noise {not json} {\"A\":\"1\"} trailing";
        let env = parse_env_output(output, ExitStatus::from_raw(1 << 8), String::new, String::new).unwrap();
        assert_eq!(env.get("A").map(String::as_str), Some("1"));
        parse_env_output("no json", ExitStatus::from_raw(0), String::new, String::new).unwrap_err();
    }
}
