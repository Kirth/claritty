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
//! | `OSC 133 ; P ; k=c ST`                     | The line of the cursor is a context row.        |
//! | `OSC 133 ; P ; k=s ST`                     | The command goes on, another line is asked for. |
//! | `OSC 133 ; P ; k=e ; env=FACTS ST`         | What the shell knows about its environment.     |
//! | `OSC 133 ; P ; k=scope ; WHAT=FACTS ST`    | A shell inside of another, see [`scope`].       |
//! | `OSC 133 ; P ; k=line [; line=LINE] ST`   | The command line up to the cursor, as typed.    |
//! | `OSC 133 ; P ; k=guard ; n=N ; line=LINE   | May `LINE` run, or is a confirmation needed?    |
//! | [; alias_url=EXPANSION] ST`                |                                                 |
//!
//! `C` also has the option `alias_url=EXPANSION`, sent when the first word of the command line is
//! an alias. `EXPANSION` is what the shell replaces that word with, percent-encoded. If it starts
//! with an alias itself, that is expanded as well. `E` right after `C` does the same for a shell that
//! sends `C` by itself, without aliases.
//!
//! A context row is an empty line in front of a prompt which the shell prints when the directory,
//! branch, host or environment is not that of the prompt before, and on which the terminal shows
//! them. The mark starts a new line if the cursor is not at the start of one. The line feed and `A`
//! follow.
//!
//! `FACTS` replace all that were reported before. They are pairs like `branch=main&nix=impure`: a
//! key of [`EnvironmentKey`] or `branch`, and a percent-encoded value. Unknown keys are ignored.
//! Everything behind the first [`MAX_ENVIRONMENT_BYTES`] is dropped, and so are values longer than
//! [`MAX_ENVIRONMENT_VALUE_BYTES`]. The pairs are a single option, as the OSC parser only splits off
//! a limited number of those. The shell sends them after `OSC 7` and before the prompt.
//!
//! The shell asks `k=guard` when Enter was pressed, in places that may be [`production`]. `N` is a
//! number it chose, and `LINE` the percent-encoded command line, or `long` is there instead of `line=`
//! if that is longer than [`MAX_CHECKED_BYTES`](production::MAX_CHECKED_BYTES). The terminal types
//! a [report](scope::report) with the fields verdict, rule and production. The verdict is 0 if the
//! command may run and 1 if it has to be confirmed because of the [rule](production::RULES) with that
//! number. It is 2 instead of 1 if the same line was asked about just before, so the shell may run it
//! if it did hold it. The last one is 1 if the shell is in production. There is one answer for every
//! time Enter is pressed. If there is none in time the shell decides, and says so with
//! `k=guard ; late=held` or `late=run`.
//!
//! `k=line` is sent before the line editor draws, whenever `LINE` is not what it was. It is
//! percent-encoded, and at most [`MAX_LINE_BYTES`](completion::MAX_LINE_BYTES) long. Without it there
//! is nothing to [complete](completion): the cursor is inside of a word, or the line is part of a longer
//! command. Shells that do not send this have their line read from the screen.
//!
//! Unknown `key=value` options after the mark letter must be ignored, so the format can grow.
//!
//! The OSC parser hands over parameters already split on `;`, which is what the `parse_*`
//! functions here take: for `OSC 133 ; D ; 1` that is `[b"133", b"D", b"1"]`.

use std::fmt::{self, Display, Formatter};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

pub mod completion;
mod glob;
pub mod kube;
pub mod production;
pub mod scope;
pub mod table;

pub use glob::glob;
pub use scope::{
    ScopeId, ScopeKind, ScopeLevel, ScopeMark, ScopeProgress, ScopeReason, ScopeTarget,
};

/// OSC number announcing the working directory.
pub const OSC_WORKING_DIRECTORY: &[u8] = b"7";

/// OSC number for semantic prompt marks.
pub const OSC_SEMANTIC_PROMPT: &[u8] = b"133";

/// Longest list of environment facts looked at, as sent.
pub const MAX_ENVIRONMENT_BYTES: usize = 1024;

/// Longest value of an environment fact, in bytes.
pub const MAX_ENVIRONMENT_VALUE_BYTES: usize = 256;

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

    /// `P ; k=c`: the line of the cursor is a context row, the prompt follows below.
    ContextRow,

    /// `P ; k=s`: a prompt for another line of the same command.
    Continuation,

    /// `P ; k=e`: what the shell knows about its environment.
    Environment(ShellEnvironment),

    /// `P ; k=scope`: something about a shell started from a shell.
    Scope(ScopeMark),

    /// `P ; k=line`: the line being typed up to the cursor, unless it is of no use.
    Line(Option<String>),

    /// `P ; k=guard`: may this command run?
    Guard(GuardQuestion),

    /// `P ; k=guard ; late`: there was no answer in time. The command was held anyway, or it runs.
    GuardLate { is_held: bool },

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

/// Whether a command line may run without being confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardQuestion {
    /// Repeated in the answer.
    pub nonce: u16,
    /// `None` if it is too long.
    pub line: Option<String>,
    /// What the first word of it stands for.
    pub alias: Option<String>,
}

/// Something a shell reports about its environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EnvironmentKey {
    /// Kind of the Nix shell, `pure` or `impure`.
    NixShell,
    /// Name of the Nix shell.
    NixName,
    /// Directory whose `.envrc` direnv loaded.
    Direnv,
    KubeContext,
    /// Namespace of the Kubernetes context, if it has one.
    KubeNamespace,
    /// `KUBECONFIG` if it is set, so the Kubernetes context was chosen for this shell. `1` if it is
    /// too long.
    Kubeconfig,
    AwsProfile,
    /// Profile whose credentials `aws-vault` provides.
    AwsVault,
    OpenStackCloud,
    /// Google Cloud project, or the configuration of `gcloud`.
    GoogleCloud,
    AzureSubscription,
    /// Name of the Python virtual environment.
    VirtualEnv,
    CondaEnv,
}

impl EnvironmentKey {
    /// All keys, in the order they are kept and shown in.
    pub const ALL: [Self; 13] = [
        Self::NixShell,
        Self::NixName,
        Self::Direnv,
        Self::KubeContext,
        Self::KubeNamespace,
        Self::Kubeconfig,
        Self::AwsProfile,
        Self::AwsVault,
        Self::OpenStackCloud,
        Self::GoogleCloud,
        Self::AzureSubscription,
        Self::VirtualEnv,
        Self::CondaEnv,
    ];

    /// Name in the wire format.
    pub fn name(self) -> &'static str {
        match self {
            Self::NixShell => "nix",
            Self::NixName => "nix_name",
            Self::Direnv => "direnv",
            Self::KubeContext => "kube",
            Self::KubeNamespace => "kube_ns",
            Self::Kubeconfig => "kubeconfig",
            Self::AwsProfile => "aws",
            Self::AwsVault => "aws_vault",
            Self::OpenStackCloud => "os_cloud",
            Self::GoogleCloud => "gcp",
            Self::AzureSubscription => "azure",
            Self::VirtualEnv => "venv",
            Self::CondaEnv => "conda",
        }
    }
}

/// What a shell reported about its environment, `OSC 133 ; P ; k=e`.
///
/// Any program can send this, so it is nothing but text to show. It is limited in size and has no
/// control characters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShellEnvironment {
    /// Git branch of the working directory, or the short hash of a detached `HEAD`.
    pub branch: Option<String>,

    /// Home directory of the shell's user.
    pub home: Option<String>,

    /// Other facts, ordered by key.
    facts: Vec<(EnvironmentKey, String)>,
}

impl ShellEnvironment {
    /// Parse `key=value` pairs separated by `&`.
    fn parse(encoded: &[u8]) -> Self {
        let mut environment = Self::default();
        for (key, value) in facts(encoded) {
            if key == b"branch" {
                environment.branch = Some(value);
            } else if key == b"home" {
                environment.home = Some(value);
            } else if let Some(key) =
                EnvironmentKey::ALL.into_iter().find(|known| known.name().as_bytes() == key)
            {
                environment.set(key, value);
            }
        }
        environment
    }

    fn set(&mut self, key: EnvironmentKey, value: String) {
        match self.facts.binary_search_by_key(&key, |(key, _)| *key) {
            Ok(index) => self.facts[index].1 = value,
            Err(index) => self.facts.insert(index, (key, value)),
        }
    }

    pub fn get(&self, key: EnvironmentKey) -> Option<&str> {
        let index = self.facts.binary_search_by_key(&key, |(key, _)| *key).ok()?;
        Some(&self.facts[index].1)
    }

    /// Everything but the branch and the home directory, ordered by key.
    pub fn iter(&self) -> impl Iterator<Item = (EnvironmentKey, &str)> {
        self.facts.iter().map(|(key, value)| (*key, value.as_str()))
    }

    /// Whether nothing is known, not even a branch.
    pub fn is_empty(&self) -> bool {
        self.branch.is_none() && self.home.is_none() && self.facts.is_empty()
    }

    /// The first fact that is not the same in `other`, apart from the branch.
    ///
    /// These are the ones for which shells print a context row.
    pub fn changed(&self, other: &Self) -> Option<EnvironmentKey> {
        EnvironmentKey::ALL
            .into_iter()
            .filter(|key| *key != EnvironmentKey::Kubeconfig)
            .find(|key| self.get(*key) != other.get(*key))
    }

    /// Bytes of text held.
    pub fn text_bytes(&self) -> usize {
        self.branch.as_ref().map_or(0, String::len)
            + self.home.as_ref().map_or(0, String::len)
            + self.facts.iter().map(|(_, value)| value.len()).sum::<usize>()
    }
}

/// Pairs of `key=value` separated by `&`, without those that are empty or beyond the limits.
fn facts(encoded: &[u8]) -> impl Iterator<Item = (&[u8], String)> {
    let mut bytes = 0;
    encoded
        .split(|byte| *byte == b'&')
        .take_while(move |pair| {
            bytes += pair.len() + 1;
            bytes <= MAX_ENVIRONMENT_BYTES + 1
        })
        .filter_map(|pair| {
            let separator = pair.iter().position(|byte| *byte == b'=')?;
            let value = sanitize(&pair[separator + 1..]);
            let fits = !value.is_empty() && value.len() <= MAX_ENVIRONMENT_VALUE_BYTES;
            fits.then_some((&pair[..separator], value))
        })
}

/// Decode a value, dropping characters that change how the text around them looks.
fn sanitize(encoded: &[u8]) -> String {
    let is_format = |c: char| matches!(c, '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let mut text = String::from_utf8_lossy(&percent_decode(encoded)).into_owned();
    text.retain(|c| !c.is_control() && !is_format(c));
    text.trim().to_owned()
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
    /// Empty row in front of the prompt for what changed since the last one (`P ; k=c`).
    Context,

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

    /// The command started a shell, which is still there. What runs in that has blocks of its own,
    /// if it is reported.
    Scope,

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

/// What there is to say about a command with regard to [`production`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct CommandFlags {
    /// It ran in production.
    pub is_production: bool,
    /// It was risky, and confirmed.
    pub is_confirmed: bool,
    /// It was risky, but the shell did not ask before running it.
    pub is_unguarded: bool,

    /// Nobody knows for certain which scope it ran in, see [`CommandRecord::is_scope_uncertain`].
    pub is_uncertain: bool,
}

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

    /// Shells the command ran in, outermost first and without the first one of the terminal. Empty
    /// for a command that was started there.
    pub scopes: Arc<[ScopeLevel]>,

    /// The command may have run somewhere else than `scopes` say, for example on another host although
    /// there are none. That is unknown rather than local.
    pub is_scope_uncertain: bool,

    /// Exit status, `None` when the shell did not report one.
    pub exit_code: Option<i32>,

    /// Wall clock time at which the command started.
    pub started_at: SystemTime,

    /// Time between `C` and `D`.
    pub duration: Duration,

    /// What the command printed.
    pub output: CapturedOutput,

    /// Whether it ran in production.
    pub flags: CommandFlags,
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
        b"P" if options.contains(&&b"k=c"[..]) => Some(ShellMark::ContextRow),
        b"P" if options.contains(&&b"k=s"[..]) => Some(ShellMark::Continuation),
        b"P" if options.contains(&&b"k=e"[..]) => {
            let facts = options.iter().find_map(|option| option.strip_prefix(b"env="));
            let environment = ShellEnvironment::parse(facts.unwrap_or_default());
            Some(ShellMark::Environment(environment))
        },
        b"P" if options.contains(&&b"k=scope"[..]) => {
            ScopeMark::parse(options).map(ShellMark::Scope)
        },
        b"P" if options.contains(&&b"k=line"[..]) => Some(ShellMark::Line(
            decode(b"line=").filter(|line| line.len() <= completion::MAX_LINE_BYTES),
        )),
        b"P" if options.contains(&&b"k=guard"[..]) => {
            if let Some(late) = options.iter().find_map(|option| option.strip_prefix(b"late=")) {
                return Some(ShellMark::GuardLate { is_held: late == b"held" });
            }
            let nonce = options.iter().find_map(|option| option.strip_prefix(b"n="))?;
            let is_number = nonce.iter().all(u8::is_ascii_digit);
            let nonce = std::str::from_utf8(nonce).ok().filter(|_| is_number)?.parse().ok()?;
            let line = decode(b"line=");
            if line.is_none() && !options.contains(&&b"long"[..]) {
                return None;
            }
            Some(ShellMark::Guard(GuardQuestion { nonce, line, alias: decode(b"alias_url=") }))
        },
        // Of the prompts only right ones are of interest, `A` is enough for the others.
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
/// Only `file://` and `kitty-shell-cwd://` URIs with an absolute path are accepted.
pub fn parse_working_directory(params: &[&[u8]]) -> Option<WorkingDirectory> {
    if params.first().copied() != Some(OSC_WORKING_DIRECTORY) {
        return None;
    }

    // A `;` in the path is not percent-encoded by every shell, so join what the parser split.
    let uri = params.get(1..)?.join(&b';');
    // That of kitty is not encoded at all, for shells that cannot do that.
    let (rest, is_encoded) = match uri.strip_prefix(b"kitty-shell-cwd://") {
        Some(rest) => (rest, false),
        None => (uri.strip_prefix(b"file://")?, true),
    };
    let path_start = rest.iter().position(|&byte| byte == b'/')?;
    let (host, path) = rest.split_at(path_start);

    let host =
        (!host.is_empty()).then(|| String::from_utf8_lossy(&percent_decode(host)).into_owned());
    let path = if is_encoded { percent_decode(path) } else { path.to_vec() };
    let path = String::from_utf8(path).ok()?;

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
        assert_eq!(parse_shell_mark(&[b"133", b"P", b"k=s"]), Some(ShellMark::Continuation));
        let end = parse_shell_mark(&[b"133", b"P", b"k=r", b"x=1", b"end"]);
        assert_eq!(end, Some(ShellMark::RightPromptEnd));
        assert_eq!(parse_shell_mark(&[b"133", b"P", b"k=i"]), None);
        assert_eq!(parse_shell_mark(&[b"133", b"P"]), None);
    }

    #[test]
    fn context_row() {
        assert_eq!(parse_shell_mark(&[b"133", b"P", b"k=c"]), Some(ShellMark::ContextRow));
        assert_eq!(parse_shell_mark(&[b"133", b"P", b"x=1", b"k=c"]), Some(ShellMark::ContextRow));
    }

    #[test]
    fn questions_about_commands() {
        let parse = |options: &[&str]| {
            let mut params = vec![&b"133"[..], b"P", b"k=guard"];
            params.extend(options.iter().map(|option| option.as_bytes()));
            parse_shell_mark(&params)
        };
        let question = |line: Option<&str>, alias: Option<&str>| {
            let (line, alias) = (line.map(Into::into), alias.map(Into::into));
            Some(ShellMark::Guard(GuardQuestion { nonce: 42, line, alias }))
        };
        assert_eq!(parse(&["n=42", "line=rm%20-rf%3B"]), question(Some("rm -rf;"), None));
        assert_eq!(parse(&["n=42", "line=k", "alias_url=a%20b"]), question(Some("k"), Some("a b")));
        assert_eq!(parse(&["n=42", "long"]), question(None, None));
        assert_eq!(parse(&["late=held"]), Some(ShellMark::GuardLate { is_held: true }));
        assert_eq!(parse(&["late=run"]), Some(ShellMark::GuardLate { is_held: false }));
        for options in [
            &["n=42"][..],
            &["line=ls"],
            &["n=", "line=ls"],
            &["n=+1", "line=ls"],
            &["n=a", "line=ls"],
            &["n=99999999999", "line=ls"],
        ] {
            assert_eq!(parse(options), None, "{options:?}");
        }
    }

    fn environment(facts: &str) -> ShellEnvironment {
        let params = [&b"133"[..], b"P", b"k=e", b"x=1", &[b"env=", facts.as_bytes()].concat()];
        match parse_shell_mark(&params) {
            Some(ShellMark::Environment(environment)) => environment,
            mark => panic!("{mark:?}"),
        }
    }

    #[test]
    fn environment_facts() {
        let env = environment("kube=prod-eu&future=1&branch=fix/a%26b&nix=impure&kube_ns=a%3Db");
        assert_eq!(env.branch.as_deref(), Some("fix/a&b"));
        let facts: Vec<_> = env.iter().collect();
        let expected = [
            (EnvironmentKey::NixShell, "impure"),
            (EnvironmentKey::KubeContext, "prod-eu"),
            (EnvironmentKey::KubeNamespace, "a=b"),
        ];
        assert_eq!(facts, expected);
        assert_eq!(env.get(EnvironmentKey::KubeContext), Some("prod-eu"));
        assert_eq!(env.get(EnvironmentKey::AwsProfile), None);
        assert_eq!(env.text_bytes(), 7 + 6 + 7 + 3);

        assert_eq!(environment("home=/home/a%20b").home.as_deref(), Some("/home/a b"));

        // Nothing at all is an environment as well, the last value counts, junk does not.
        assert!(environment("").is_empty());
        assert_eq!(
            parse_shell_mark(&[b"133", b"P", b"k=e"]),
            Some(ShellMark::Environment(ShellEnvironment::default()))
        );
        assert!(environment("&&=&aws&=x&aws=&branch=%20&AWS=x").is_empty());
        assert_eq!(environment("aws=a&aws=b").get(EnvironmentKey::AwsProfile), Some("b"));
        for (i, key) in EnvironmentKey::ALL.into_iter().enumerate() {
            let env = environment(&format!("{}=x", key.name()));
            assert_eq!(env.iter().collect::<Vec<_>>(), [(key, "x")]);
            assert!(EnvironmentKey::ALL[..i].iter().all(|other| *other < key));
        }
    }

    #[test]
    fn environment_is_bounded_and_clean() {
        let fits = "x".repeat(MAX_ENVIRONMENT_VALUE_BYTES);
        assert_eq!(environment(&format!("aws={fits}")).text_bytes(), fits.len());
        assert!(environment(&format!("aws={fits}x")).is_empty());

        // What does not fit as a whole is dropped along with everything behind it.
        let long = format!("junk={}", "x".repeat(MAX_ENVIRONMENT_BYTES - "&aws=a".len() - 5));
        assert_eq!(environment(&format!("{long}&aws=a")).text_bytes(), 1);
        assert!(environment(&format!("{long}&aws=ab&gcp=c")).is_empty());

        let env = environment("branch=%1b%5D0;x%07a%0Ab%C2%9B%E2%80%AEc%FF&aws=%00%7F");
        assert_eq!(env.branch.as_deref(), Some("]0;xabc\u{fffd}"));
        assert_eq!(env.get(EnvironmentKey::AwsProfile), None);
    }

    #[test]
    fn environment_changes() {
        let env = environment("branch=main&aws=dev&kubeconfig=1");
        assert_eq!(env.changed(&environment("branch=other&aws=dev")), None);
        assert_eq!(env.changed(&environment("aws=prod")), Some(EnvironmentKey::AwsProfile));
        assert_eq!(env.changed(&environment("nix=pure")), Some(EnvironmentKey::NixShell));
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
    fn working_directory_as_it_is() {
        assert_eq!(
            parse_working_directory(&[b"7", b"kitty-shell-cwd://h/tmp/%41 b", b"c"]),
            Some(WorkingDirectory {
                host: Some("h".into()),
                path: PathBuf::from("/tmp/%41 b;c")
            })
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
