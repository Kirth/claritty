//! Desktop notifications for finished commands.
//!
//! They are sent with `notify-send`, which practically every Linux desktop has, or with
//! `osascript` on macOS. The command line goes through the same redaction as the history, since
//! notifications show on locked screens and are kept by some desktops. Output is never part of it.

use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use log::{debug, info};

use claritty_core::CommandRecord;
use claritty_store::Redactor;

use crate::claritty::overlay::blocks::format_duration;

/// Most characters shown of a command.
const MAX_COMMAND: usize = 200;

/// Text of a notification.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Text {
    title: String,
    body: String,
}

impl Text {
    fn new(command: &str, exit_code: Option<i32>, duration: Duration) -> Self {
        let title = match exit_code {
            None => "Command finished".into(),
            Some(0) => "Command succeeded".into(),
            Some(code) => format!("Command failed with exit status {code}"),
        };

        let mut lines = command.trim().lines();
        let line = lines.next().unwrap_or_default();
        let mut shown: String = line.chars().take(MAX_COMMAND).collect();
        if shown.len() < line.len() || lines.next().is_some() {
            shown.push('…');
        }
        let shown: String = shown.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
        let duration = format_duration(duration);
        let body = if shown.is_empty() {
            format!("After {duration}")
        } else {
            format!("{shown}\nAfter {duration}")
        };
        Self { title, body }
    }
}

/// Tell the user about a finished command, without waiting for it.
///
/// `redact` are the patterns of the configuration.
pub fn send(record: &CommandRecord, redact: &[String]) {
    let (command, exit_code, duration) =
        (record.command.clone(), record.exit_code, record.duration);
    let redact = redact.to_vec();
    show(move || {
        let command = Redactor::new(&redact).redact_command(&command).into_owned();
        Text::new(&command, exit_code, duration)
    });
}

/// Tell the user about something else, without waiting for it.
pub fn notify(title: String, body: String) {
    show(move || Text { title, body });
}

fn show(text: impl FnOnce() -> Text + Send + 'static) {
    let spawned = thread::Builder::new().name("claritty notification".into()).spawn(move || {
        let text = text();
        let Some(mut program) = program(&text) else { return };
        program.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        match program.status() {
            Ok(status) => debug!("Sent a notification: {status}"),
            Err(err) => info!("Cannot send notifications with {:?}: {err}", program.get_program()),
        }
    });
    if let Err(err) = spawned {
        info!("Cannot send notifications: {err}");
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn program(text: &Text) -> Option<Command> {
    // The body may be read as markup.
    let body = text.body.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let mut command = Command::new("notify-send");
    command.args(["--app-name=Claritty", "--", &text.title, &body]);
    Some(command)
}

#[cfg(target_os = "macos")]
fn program(text: &Text) -> Option<Command> {
    let mut command = Command::new("osascript");
    command.args(["-e", "on run argv"]);
    command.args(["-e", "display notification (item 2 of argv) with title (item 1 of argv)"]);
    command.args(["-e", "end run", "--", &text.title, &text.body]);
    Some(command)
}

/// There is no program for it.
#[cfg(windows)]
fn program(_text: &Text) -> Option<Command> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts() {
        let text = |command: &str, exit_code| {
            let Text { title, body } = Text::new(command, exit_code, Duration::from_secs(70));
            (title, body)
        };
        assert_eq!(
            text("cargo test", Some(0)),
            ("Command succeeded".into(), "cargo test\nAfter 1m10s".into())
        );
        assert_eq!(text("a\tb\nc", Some(2)).1, "a b…\nAfter 1m10s");
        assert_eq!(text("", None), ("Command finished".into(), "After 1m10s".into()));
        assert!(text(&"x".repeat(500), None).1.starts_with(&format!("{}…\n", "x".repeat(200))));
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn arguments_are_neither_options_nor_markup() {
        let command = program(&Text::new("--help <b> & x", Some(0), Duration::ZERO)).unwrap();
        let arguments: Vec<_> = command.get_args().map(|arg| arg.to_str().unwrap()).collect();
        assert_eq!(
            arguments[1..],
            ["--", "Command succeeded", "--help &lt;b&gt; &amp; x\nAfter <1ms"]
                .map(|text| text.replace("<1", "&lt;1"))
        );
    }
}
