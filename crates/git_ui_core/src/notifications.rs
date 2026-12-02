use editor::Editor;
use gpui::App;
use gpui::AppContext as _;
use gpui::Context;
use gpui::Entity;
use gpui::Window;
use gpui_shared_string::SharedString;
use icons::IconName;
use language::Buffer;
use notifications::status_toast::StatusToast;
use ui::Color;
use ui::Icon;
use ui::IconSize;
use workspace::Workspace;

pub fn open_output(
    operation: impl Into<SharedString>,
    workspace: &mut Workspace,
    output: &str,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let operation = operation.into();

    let plain_text = terminal::strip_ansi_text(output.as_bytes());

    let buffer = cx.new(|cx| Buffer::local(plain_text.as_str(), cx));
    buffer.update(cx, |buffer, cx| {
        buffer.set_capability(language::Capability::ReadOnly, cx);
    });
    let editor = cx.new(|cx| {
        let mut editor = Editor::for_buffer(buffer, None, window, cx);
        editor.buffer().update(cx, |buffer, cx| {
            buffer.set_title(format!("Output from git {operation}"), cx);
        });
        editor.set_read_only(true);
        editor
    });

    workspace.add_item_to_center(Box::new(editor), window, cx);
}

fn is_non_fast_forward_error(error_message: &str) -> bool {
    (error_message.contains("[rejected]")
        && (error_message.contains("(non-fast-forward)") || error_message.contains("(fetch first)")))
        || (error_message.contains("Updates were rejected")
            && (error_message.contains("behind") || error_message.contains("remote")))
}

/// Longest reason shown in a toast, which is one line that grows with its text.
const TOAST_REASON_MAX_CHARS: usize = 90;

/// The line of a git error that says why it failed: git's first `fatal:` or
/// `error:` line without the prefix, else the first line that isn't a header
/// ending in a colon.
fn git_error_reason(message: &str) -> Option<&str> {
    let after = |prefix: &str| {
        let rest = &message[message.find(prefix)? + prefix.len()..];
        Some(rest.lines().next().unwrap_or(rest).trim())
    };
    let mut lines = message.lines().map(str::trim).filter(|line| !line.is_empty());
    after("fatal: ")
        .or_else(|| after("error: "))
        .filter(|reason| !reason.is_empty())
        .or_else(|| lines.clone().find(|line| !line.ends_with(':')))
        .or_else(|| lines.next())
}

/// The toast's text, and whether the error holds more than it shows (so the
/// toast offers the full output). A failure is often a normal, lasting state
/// (several remotes and none set), so the toast itself says why.
fn git_error_toast_title(action: &str, message: &str) -> (String, bool) {
    if action == "push" && is_non_fast_forward_error(message) {
        return ("Push rejected: fetch and integrate remote changes before pushing again".to_owned(), true);
    }
    let Some(reason) = git_error_reason(message) else {
        return (format!("git {action} failed"), false);
    };
    let has_more = reason != message.trim();
    match reason.char_indices().nth(TOAST_REASON_MAX_CHARS) {
        Some((end, _)) => (format!("git {action} failed: {}…", reason[..end].trim_end()), true),
        None => (format!("git {action} failed: {reason}"), has_more),
    }
}

pub fn show_error_toast(workspace: Entity<Workspace>, action: impl Into<SharedString>, e: anyhow::Error, cx: &mut App) {
    let action = action.into();
    let message = e.to_string().trim().to_owned();
    cx.defer(move |cx| {
        workspace.update(cx, |workspace, cx| {
            let workspace_weak = cx.weak_entity();
            let (title, has_more) = git_error_toast_title(&action, &message);
            let toast = StatusToast::new(title, cx, |this, _cx| {
                let this = this.icon(Icon::new(IconName::XCircle).size(IconSize::Small).color(Color::Error));
                if !has_more {
                    return this.dismiss_button(true);
                }
                this.action("View Log", move |window, cx| {
                    let message = message.clone();
                    let action = action.clone();
                    workspace_weak
                        .update(cx, move |workspace, cx| open_output(action, workspace, &message, window, cx))
                        .ok();
                })
            });
            workspace.toggle_status_toast(toast, cx);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::TOAST_REASON_MAX_CHARS;
    use super::git_error_reason;
    use super::git_error_toast_title;

    #[test]
    fn git_error_reason_works() {
        assert_eq!(git_error_reason(""), None);
        assert_eq!(git_error_reason("No remote configured"), Some("No remote configured"));
        assert_eq!(
            git_error_reason("remote: denied\nfatal: unable to access 'u': no host\nhint: retry"),
            Some("unable to access 'u': no host")
        );
        assert_eq!(
            git_error_reason("error: Your local changes would be overwritten by merge:\n\ta.txt\nAborting"),
            Some("Your local changes would be overwritten by merge:")
        );
        // `fatal:` wins over an earlier `error:`.
        assert_eq!(git_error_reason("error: first\nfatal: second"), Some("second"));
        assert_eq!(git_error_reason("Failed to reset:\n\nbad revision"), Some("bad revision"));
        assert_eq!(git_error_reason("Failed to reset:"), Some("Failed to reset:"));
    }

    #[test]
    fn git_error_toast_title_works() {
        assert_eq!(git_error_toast_title("push", ""), ("git push failed".to_owned(), false));
        assert_eq!(
            git_error_toast_title("push", "No remote configured"),
            ("git push failed: No remote configured".to_owned(), false)
        );
        assert_eq!(
            git_error_toast_title("pull", "fatal: not possible to fast-forward\nhint: x"),
            ("git pull failed: not possible to fast-forward".to_owned(), true)
        );
        let (title, has_more) = git_error_toast_title("fetch", &"é".repeat(TOAST_REASON_MAX_CHARS + 1));
        assert_eq!(title, format!("git fetch failed: {}…", "é".repeat(TOAST_REASON_MAX_CHARS)));
        assert!(has_more);
        let (title, has_more) =
            git_error_toast_title("push", "! [rejected] main -> main (non-fast-forward)\nerror: failed to push");
        assert!(title.starts_with("Push rejected"));
        assert!(has_more);
    }
}
