//! Shared types and wire formats for Claritty's shell awareness.
//!
//! This crate is the contract between the pieces of Claritty that are developed independently:
//! the shell integration scripts (which emit the escape sequences), the terminal core (which
//! parses them and tracks command blocks), the store (which persists finished commands) and the
//! UI (which draws blocks and queries history). It has no dependencies on purpose.
//!
//! # Wire format
//!
//! The shell integration scripts emit these sequences. `ST` is either `BEL` or `ESC \`.
//!
//! | Sequence                                   | Meaning                                         |
//! |--------------------------------------------|-------------------------------------------------|
//! | `OSC 7 ; file://HOST/PATH ST`              | Working directory changed. `PATH` is            |
//! |                                            | percent-encoded.                                |
//! | `OSC 133 ; A ST`                           | A prompt starts on this line.                   |
//! | `OSC 133 ; B ST`                           | The prompt ended, the user's input starts.      |
//! | `OSC 133 ; C [; cmdline_url=COMMAND] ST`   | The command was accepted and its output starts. |
//! |                                            | `COMMAND` is the percent-encoded command line.  |
//! | `OSC 133 ; D [; EXIT] ST`                  | The command finished with status `EXIT`.        |
//! | `OSC 133 ; E ; alias_url=EXPANSION ST`     | What the running command's alias stands for.    |
//! | `OSC 133 ; P ; k=r ST`                     | A right prompt starts.                          |
//! | `OSC 133 ; P ; k=r ; end ST`               | A right prompt ends.                            |
//!
//! `C` also has the option `alias_url=EXPANSION`, sent when the first word of the command line is
//! an alias. `EXPANSION` is what the shell replaces that word with, percent-encoded. If it starts
//! with an alias itself, that is expanded as well. `E` right after `C` does the same for a shell that
//! sends `C` by itself, without aliases.
//!
//! Unknown `key=value` options after the mark letter must be ignored, so the format can grow.
//!
//! The OSC parser hands over parameters already split on `;`, which is what the `parse_*`
//! functions here take: for `OSC 133 ; D ; 1` that is `[b"133", b"D", b"1"]`.

use std::fmt::{self, Display, Formatter};
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

/// OSC number announcing the working directory.
pub const OSC_WORKING_DIRECTORY: &[u8] = b"7";

/// OSC number for semantic prompt marks.
pub const OSC_SEMANTIC_PROMPT: &[u8] = b"133";

/// Identifier of a command block, unique within one terminal for its lifetime.
///
/// Ids are handed out in increasing order, so a larger id is a later block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BlockId(pub u64);

impl Display for BlockId {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A semantic prompt mark, `OSC 133`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellMark {
    /// `A`: a prompt starts on the current line.
    PromptStart,

    /// `B`: the prompt ended and the user's input starts at the cursor.
    InputStart,

    /// `P ; k=r`: a prompt at the right edge starts at the cursor.
    RightPromptStart,

    /// `P ; k=r ; end`: the prompt at the right edge ends at the cursor.
    RightPromptEnd,

    /// `C`: the command was accepted, everything printed from here on is its output.
    OutputStart {
        /// Command line as reported by the shell, when it sent one.
        command: Option<String>,

        /// What the first word of the command line stands for, if it is an alias.
        alias: Option<String>,
    },

    /// `E`: what the first word of the running command stands for, if `C` could not tell.
    Alias { alias: String },

    /// `D`: the command finished.
    CommandEnd {
        /// Exit status, when the shell sent one. A `D` without status is sent when a prompt is
        /// redrawn without a command having run (empty line, `Ctrl+C` at the prompt).
        exit_code: Option<i32>,
    },
}

/// Working directory reported by the shell, `OSC 7`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingDirectory {
    /// Host name from the URI. `None` when the URI had an empty host.
    pub host: Option<String>,

    /// Absolute path on that host.
    pub path: PathBuf,
}

/// Where a row sits within a command block. Stored per grid row by the terminal core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowKind {
    /// First row of the prompt (`A`).
    Prompt,

    /// Row on which the output starts (`C`).
    Output,
}

/// State of a command block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlockState {
    /// The prompt is showing and the user may be typing.
    Prompt,

    /// The command is running.
    Running,

    /// The command finished, see the block's exit code.
    Finished,

    /// The prompt is gone without having run a command: an empty command line, `Ctrl+C`, or a
    /// prompt that was drawn again further down. There is nothing to decorate, the block only
    /// tells its rows from the output above.
    Abandoned,
}

/// Output of a command as captured by the terminal core.
///
/// The text is what a reader would have seen: escape sequences are gone and a line that was
/// overwritten with carriage returns (a progress bar) holds its final content. Output written to
/// the alternate screen is not captured.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapturedOutput {
    /// Captured text with `\n` line ends. When the output went over the capture limit the head
    /// and the tail are kept, with [`TRUNCATION_MARKER`] on a line of its own between them.
    pub text: String,

    /// Number of bytes dropped from the middle, 0 when nothing was dropped. All of them when
    /// commands finish so fast that their output is not worth keeping, `text` is empty then.
    pub truncated_bytes: u64,

    /// Number of lines the command printed, including dropped ones.
    pub total_lines: u64,
}

/// Line standing in for the dropped middle of a truncated [`CapturedOutput`].
pub const TRUNCATION_MARKER: &str = "[… output truncated …]";

/// Default limit for [`CapturedOutput::text`], split evenly between head and tail.
pub const DEFAULT_CAPTURE_LIMIT: usize = 512 * 1024;

/// A finished command, as the terminal core reports it.
///
/// Context the terminal cannot know (git branch, a session id) is added by the recorder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandRecord {
    /// Block the command belongs to.
    pub block: BlockId,

    /// Command line. From the shell when it sent one, otherwise read back from the grid.
    pub command: String,

    /// Working directory when the command started.
    pub cwd: Option<PathBuf>,

    /// Host the shell reported, `None` for a shell that never sent `OSC 7`.
    pub host: Option<String>,

    /// Exit status, `None` when the shell did not report one.
    pub exit_code: Option<i32>,

    /// Wall clock time at which the command started.
    pub started_at: SystemTime,

    /// Time between `C` and `D`.
    pub duration: Duration,

    /// What the command printed.
    pub output: CapturedOutput,
}

/// Parse the parameters of an `OSC 133` sequence, including the leading `133`.
///
/// Returns `None` for anything that is not a mark this crate knows.
pub fn parse_shell_mark(params: &[&[u8]]) -> Option<ShellMark> {
    if params.first().copied() != Some(OSC_SEMANTIC_PROMPT) {
        return None;
    }

    let options = params.get(2..).unwrap_or_default();
    let decode = |key: &[u8]| {
        let encoded = options.iter().find_map(|option| option.strip_prefix(key))?;
        Some(String::from_utf8_lossy(&percent_decode(encoded)).into_owned())
    };
    match *params.get(1)? {
        b"A" => Some(ShellMark::PromptStart),
        b"B" => Some(ShellMark::InputStart),
        b"C" => {
            let command = decode(b"cmdline_url=");
            Some(ShellMark::OutputStart { command, alias: decode(b"alias_url=") })
        },
        b"E" => decode(b"alias_url=").map(|alias| ShellMark::Alias { alias }),
        // Only right prompts are of interest, `A` is enough for the others.
        b"P" if options.contains(&&b"k=r"[..]) => Some(if options.contains(&&b"end"[..]) {
            ShellMark::RightPromptEnd
        } else {
            ShellMark::RightPromptStart
        }),
        b"D" => {
            // The status is the first option that is not a `key=value` pair.
            let exit_code = options
                .iter()
                .find(|option| !option.contains(&b'='))
                .and_then(|status| std::str::from_utf8(status).ok())
                .and_then(|status| status.trim().parse().ok());
            Some(ShellMark::CommandEnd { exit_code })
        },
        _ => None,
    }
}

/// Parse the parameters of an `OSC 7` sequence, including the leading `7`.
///
/// Only `file://` URIs with an absolute path are accepted.
pub fn parse_working_directory(params: &[&[u8]]) -> Option<WorkingDirectory> {
    if params.first().copied() != Some(OSC_WORKING_DIRECTORY) {
        return None;
    }

    // A `;` in the path is not percent-encoded by every shell, so join what the parser split.
    let uri = params.get(1..)?.join(&b';');
    let rest = uri.strip_prefix(b"file://")?;
    let path_start = rest.iter().position(|&byte| byte == b'/')?;
    let (host, path) = rest.split_at(path_start);

    let host =
        (!host.is_empty()).then(|| String::from_utf8_lossy(&percent_decode(host)).into_owned());
    let path = String::from_utf8(percent_decode(path)).ok()?;

    Some(WorkingDirectory { host, path: PathBuf::from(path) })
}

/// Decode `%XX` escapes. Malformed escapes are kept as they are.
pub fn percent_decode(input: &[u8]) -> Vec<u8> {
    fn hex(byte: u8) -> Option<u8> {
        (byte as char).to_digit(16).map(|digit| digit as u8)
    }

    let mut decoded = Vec::with_capacity(input.len());
    let mut i = 0;
    while i < input.len() {
        let escaped = (input[i] == b'%')
            .then(|| Some(hex(*input.get(i + 1)?)? << 4 | hex(*input.get(i + 2)?)?))
            .flatten();
        match escaped {
            Some(byte) => {
                decoded.push(byte);
                i += 3;
            },
            None => {
                decoded.push(input[i]);
                i += 1;
            },
        }
    }
    decoded
}

/// Percent-encode everything but unreserved characters and `/`.
///
/// This is what the Rust side uses when it has to produce the wire format, mostly in tests.
pub fn percent_encode(input: &[u8]) -> String {
    let mut encoded = String::with_capacity(input.len());
    for &byte in input {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_marks() {
        assert_eq!(parse_shell_mark(&[b"133", b"A"]), Some(ShellMark::PromptStart));
        assert_eq!(parse_shell_mark(&[b"133", b"B"]), Some(ShellMark::InputStart));
        assert_eq!(parse_shell_mark(&[b"133", b"A", b"aid=7"]), Some(ShellMark::PromptStart));
    }

    #[test]
    fn right_prompt_marks() {
        assert_eq!(parse_shell_mark(&[b"133", b"P", b"k=r"]), Some(ShellMark::RightPromptStart));
        let end = parse_shell_mark(&[b"133", b"P", b"k=r", b"x=1", b"end"]);
        assert_eq!(end, Some(ShellMark::RightPromptEnd));
        assert_eq!(parse_shell_mark(&[b"133", b"P", b"k=i"]), None);
        assert_eq!(parse_shell_mark(&[b"133", b"P"]), None);
    }

    #[test]
    fn output_start_with_and_without_command() {
        assert_eq!(
            parse_shell_mark(&[b"133", b"C"]),
            Some(ShellMark::OutputStart { command: None, alias: None })
        );
        assert_eq!(
            parse_shell_mark(&[b"133", b"C", b"cmdline_url=echo%20%22a%3Bb%22"]),
            Some(ShellMark::OutputStart { command: Some("echo \"a;b\"".into()), alias: None })
        );
    }

    #[test]
    fn output_start_with_alias() {
        let expected =
            ShellMark::OutputStart { command: Some("ll x".into()), alias: Some("ls -l".into()) };
        // In any order, among options from the future.
        for options in [
            [&b"cmdline_url=ll%20x"[..], b"alias_url=ls%20-l", b"x=1"],
            [b"x=1", b"alias_url=ls%20-l", b"cmdline_url=ll%20x"],
        ] {
            let params = [&[&b"133"[..], b"C"], &options[..]].concat();
            assert_eq!(parse_shell_mark(&params), Some(expected.clone()));
        }
    }

    #[test]
    fn alias_on_its_own() {
        let alias = parse_shell_mark(&[b"133", b"E", b"x=1", b"alias_url=ls%20-F"]);
        assert_eq!(alias, Some(ShellMark::Alias { alias: "ls -F".into() }));
        assert_eq!(parse_shell_mark(&[b"133", b"E"]), None);
    }

    #[test]
    fn command_end() {
        assert_eq!(
            parse_shell_mark(&[b"133", b"D", b"101"]),
            Some(ShellMark::CommandEnd { exit_code: Some(101) })
        );
        assert_eq!(
            parse_shell_mark(&[b"133", b"D"]),
            Some(ShellMark::CommandEnd { exit_code: None })
        );
        assert_eq!(
            parse_shell_mark(&[b"133", b"D", b"aid=7", b"0"]),
            Some(ShellMark::CommandEnd { exit_code: Some(0) })
        );
    }

    #[test]
    fn unknown_marks_are_rejected() {
        assert_eq!(parse_shell_mark(&[b"133"]), None);
        assert_eq!(parse_shell_mark(&[b"133", b"Z"]), None);
        assert_eq!(parse_shell_mark(&[b"7", b"A"]), None);
    }

    #[test]
    fn working_directory() {
        assert_eq!(
            parse_working_directory(&[b"7", b"file://build-02/home/dev/my%20project"]),
            Some(WorkingDirectory {
                host: Some("build-02".into()),
                path: PathBuf::from("/home/dev/my project"),
            })
        );
        assert_eq!(
            parse_working_directory(&[b"7", b"file:///tmp"]),
            Some(WorkingDirectory { host: None, path: PathBuf::from("/tmp") })
        );
    }

    #[test]
    fn working_directory_with_split_path() {
        assert_eq!(
            parse_working_directory(&[b"7", b"file://h/tmp/a", b"b"]),
            Some(WorkingDirectory { host: Some("h".into()), path: PathBuf::from("/tmp/a;b") })
        );
    }

    #[test]
    fn working_directory_rejects_other_uris() {
        assert_eq!(parse_working_directory(&[b"7", b"https://example.org/x"]), None);
        assert_eq!(parse_working_directory(&[b"7", b"file://host"]), None);
        assert_eq!(parse_working_directory(&[b"7"]), None);
    }

    #[test]
    fn percent_round_trip() {
        let raw = "/tmp/ä b;c%d".as_bytes();
        assert_eq!(percent_decode(percent_encode(raw).as_bytes()), raw);
        assert_eq!(percent_decode(b"100%"), b"100%");
        assert_eq!(percent_decode(b"%zz%4"), b"%zz%4");
    }
}
