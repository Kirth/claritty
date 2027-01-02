//! Automatic shell integration.
//!
//! Claritty learns where commands start and end, how they exit and where they run from escape
//! sequences the shell sends (the wire format is in `claritty_core`). The scripts that make a
//! shell send them live in `extra/shell-integration`. They are embedded in the binary, written
//! to a private per-user directory and loaded into the shell Claritty starts, without the user
//! having to touch their startup files:
//!
//! - zsh: `ZDOTDIR` points at a directory whose `.zshenv` puts the user's `ZDOTDIR` back, runs
//!   their `.zshenv` and loads the integration. zsh then reads the remaining startup files from
//!   the user's `ZDOTDIR` as usual.
//! - bash: started as `bash --posix` with `ENV` pointing at the integration. In POSIX mode an
//!   interactive bash reads `$ENV` and nothing else; the script leaves POSIX mode and runs the
//!   startup files bash would have run.
//! - fish: the directory goes first in `XDG_DATA_DIRS`, where fish picks up
//!   `fish/vendor_conf.d/claritty.fish`, which puts `XDG_DATA_DIRS` back.
//!
//! Other shells, and commands given with `-e`, are left alone.
//!
//! Environment contract (also in `docs/shell-integration.md`):
//!
//! - `CLARITTY_SHELL_INTEGRATION=0` in Claritty's environment turns injection off; in a shell's
//!   environment it stops the scripts from loading, also when sourced by hand.
//! - `CLARITTY_SHELL_INTEGRATION_DIR` is set for shells Claritty injected into: the directory
//!   holding `claritty.bash`, `claritty.zsh` and `claritty.fish`.
//! - `CLARITTY_PROMPT` is `managed` when the scripts are to replace the prompt. Anything else, at
//!   any prompt, leaves the prompt to the user. `0` in Claritty's environment is passed on.
//! - `CLARITTY_PROMPT_SYMBOL`, `CLARITTY_PROMPT_SYMBOL_ROOT`, `CLARITTY_PROMPT_ACCENT` and
//!   `CLARITTY_PROMPT_ERROR` are the symbols and colors (SGR parameters) of the managed prompt.
//! - `CLARITTY_CONTEXT_ROWS` is `1` when the scripts are to print an empty row above the prompt
//!   whenever the context changed.
//! - `CLARITTY_SCOPES` is `0` when the scripts are not to wrap commands that start other shells, and
//!   the other `CLARITTY_SCOPES_*` say how they do it, see [`ScopesConfig`].
//! - `CLARITTY_PRODUCTION` says when the scripts ask before a command runs: `1` always, as the shell is
//!   in production, `2` for commands that name another place, `3` until an answer told which of these
//!   it is, and `0` never. `CLARITTY_PRODUCTION_HOSTS` and `CLARITTY_PRODUCTION_CONTEXTS` are the
//!   patterns this depends on. They are not sent to other hosts.
//! - `carry` in the integration directory is what the scripts send to other hosts, see `carry.rs`.
//! - `CLARITTY_SI_*` variables carry what the injection changed to the scripts, which remove
//!   them during startup. They are private.

use std::collections::HashMap;
#[cfg(unix)]
use std::fs::{self, DirBuilder, OpenOptions};
#[cfg(unix)]
use std::io::{self, Write};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use log::{debug, warn};
use serde::Serialize;

use alacritty_config_derive::ConfigDeserialize;
use alacritty_terminal::tty::{Options as PtyOptions, Shell};
use claritty_core::production::Rules;

use crate::claritty::overlay::Theme;
use crate::config::UiConfig;

#[cfg(unix)]
mod carry;
#[cfg(test)]
mod tests;

/// Turns the integration off when set to `0`.
pub const ENV_ENABLE: &str = "CLARITTY_SHELL_INTEGRATION";

/// Directory holding the integration scripts, set for shells Claritty injected into.
pub const ENV_DIR: &str = "CLARITTY_SHELL_INTEGRATION_DIR";

/// Whether the scripts replace the prompt.
pub const ENV_PROMPT: &str = "CLARITTY_PROMPT";

/// Symbols of the managed prompt.
const ENV_PROMPT_SYMBOL: &str = "CLARITTY_PROMPT_SYMBOL";
const ENV_PROMPT_SYMBOL_ROOT: &str = "CLARITTY_PROMPT_SYMBOL_ROOT";

/// Colors of the managed prompt after success and failure, as SGR parameters.
const ENV_PROMPT_ACCENT: &str = "CLARITTY_PROMPT_ACCENT";
const ENV_PROMPT_ERROR: &str = "CLARITTY_PROMPT_ERROR";

/// Whether the scripts print a row for the context.
const ENV_CONTEXT_ROWS: &str = "CLARITTY_CONTEXT_ROWS";

/// Whether the scripts wrap commands that start other shells, and which: `ssh`, `nix` and `shell`.
const ENV_SCOPES: &str = "CLARITTY_SCOPES";
const ENV_SCOPES_WRAP: &str = "CLARITTY_SCOPES_WRAP";

/// Whether ssh gets a keepalive, and hosts for which it is left alone, separated by spaces.
const ENV_SCOPES_KEEPALIVE: &str = "CLARITTY_SCOPES_KEEPALIVE";
const ENV_SCOPES_SSH_EXCLUDE: &str = "CLARITTY_SCOPES_SSH_EXCLUDE";

/// Whether to load the integration on other hosts, and the hosts for which that is not done.
const ENV_SCOPES_REMOTE: &str = "CLARITTY_SCOPES_REMOTE";
const ENV_SCOPES_REMOTE_EXCLUDE: &str = "CLARITTY_SCOPES_REMOTE_EXCLUDE";
const ENV_SCOPES_CONTAINERS: &str = "CLARITTY_SCOPES_CONTAINERS";
const ENV_SCOPES_CONTAINER_EXCLUDE: &str = "CLARITTY_SCOPES_CONTAINER_EXCLUDE";

/// Whether hosts that do not take it are remembered in a file, and whether the message of the day is
/// shown, which the server leaves out.
const ENV_SCOPES_REMOTE_REMEMBER: &str = "CLARITTY_SCOPES_REMOTE_REMEMBER";
const ENV_SCOPES_REMOTE_MOTD: &str = "CLARITTY_SCOPES_REMOTE_MOTD";

/// When the scripts ask before a command runs, and the patterns that depends on.
const ENV_PRODUCTION: &str = "CLARITTY_PRODUCTION";
const ENV_PRODUCTION_HOSTS: &str = "CLARITTY_PRODUCTION_HOSTS";
const ENV_PRODUCTION_CONTEXTS: &str = "CLARITTY_PRODUCTION_CONTEXTS";

/// Longest symbol of the prompt, in characters.
const MAX_SYMBOL_CHARS: usize = 16;

/// The scripts, by their path inside the integration directory.
const FILES: [(&str, &str); 5] = [
    ("claritty.bash", include_str!("../../extra/shell-integration/claritty.bash")),
    ("claritty.zsh", include_str!("../../extra/shell-integration/claritty.zsh")),
    ("claritty.fish", include_str!("../../extra/shell-integration/claritty.fish")),
    ("zsh/.zshenv", include_str!("../../extra/shell-integration/zsh/.zshenv")),
    (
        "fish/vendor_conf.d/claritty.fish",
        include_str!("../../extra/shell-integration/fish/vendor_conf.d/claritty.fish"),
    ),
];

/// One of [`FILES`].
#[cfg(unix)]
fn script(name: &str) -> &'static str {
    FILES.iter().find(|(path, _)| *path == name).map(|(_, contents)| *contents).unwrap_or_default()
}

/// What `XDG_DATA_DIRS` stands for when it is unset, by the XDG base directory specification.
///
/// fish 4.3 and later use the same. Older fish only looks in its own data directory then, so
/// one installed outside of these reads their vendor files in addition.
const DEFAULT_XDG_DATA_DIRS: &str = "/usr/local/share:/usr/share";

/// Places bash distributions compile in as the system bashrc (`SYS_BASHRC`).
const SYSTEM_BASHRCS: [&str; 3] = ["/etc/bash.bashrc", "/etc/bash/bashrc", "/etc/bashrc"];

/// `[shell_integration]` config section.
#[derive(ConfigDeserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub struct ShellIntegration {
    /// Load the shell integration into the shells Claritty starts.
    pub enabled: bool,

    /// Inject into bash.
    pub bash: bool,

    /// Inject into zsh.
    pub zsh: bool,

    /// Inject into fish.
    pub fish: bool,
}

impl Default for ShellIntegration {
    fn default() -> Self {
        Self { enabled: true, bash: true, zsh: true, fish: true }
    }
}

/// `[prompt]` config section.
#[derive(ConfigDeserialize, Serialize, Clone, Debug, PartialEq, Eq)]
pub struct PromptConfig {
    /// Replace the prompt of the shell with a single symbol.
    pub managed: bool,

    /// The prompt.
    pub symbol: String,

    /// The prompt of root.
    pub symbol_root: String,
}

impl Default for PromptConfig {
    fn default() -> Self {
        Self { managed: true, symbol: "❯".into(), symbol_root: "#".into() }
    }
}

/// Most columns a scope can be indented by.
const MAX_INDENT: f32 = 4.;

/// Most levels of scopes that can be told apart by their indentation.
const MAX_INDENT_LEVELS: usize = 15;

/// `[scopes]` config section: shells started from other shells.
#[derive(ConfigDeserialize, Serialize, Clone, Debug, PartialEq)]
pub struct ScopesConfig {
    /// Have the shell announce the shells it starts.
    pub enabled: bool,

    /// Do that for `ssh` and `mosh`.
    pub wrap_ssh: bool,

    /// Do that for `nix-shell`, `nix develop` and `nix shell`.
    pub wrap_nix: bool,

    /// Do that for shells in pods, opened with `kubectl`.
    pub wrap_kubectl: bool,

    /// Do that for shells in containers, opened with `docker` or `podman`.
    pub wrap_docker: bool,

    /// Do that for shells of other users, opened with `sudo` or `su`.
    pub wrap_sudo: bool,

    /// Have ssh notice lost connections, unless its configuration says something about that.
    pub keepalive: bool,

    /// Patterns of hosts for which `ssh` and `mosh` are left alone.
    pub ssh_exclude: Vec<String>,

    /// Load the integration into shells on other hosts.
    pub remote_integration: bool,

    /// Patterns of hosts for which that is not done, optionally with a user.
    pub remote_exclude: Vec<String>,

    /// Do not try again for 30 days if a host did not take it.
    pub remote_remember_failures: bool,

    /// Print the message of the day of other hosts, which servers do not with the integration.
    pub remote_motd: bool,

    /// Have shells in containers report their prompts, if opened with `exec` of `kubectl`, `docker`
    /// or `podman`.
    pub container_integration: bool,

    /// Patterns of Kubernetes contexts, and of containers of docker, for which that is not done.
    pub container_exclude: Vec<String>,

    /// Columns to move the rows of a shell to the right, compared to those of the one around it.
    indent: f32,

    /// How many shells inside of each other are moved further.
    indent_levels: usize,
}

impl ScopesConfig {
    /// Columns to move rows by for every level, `0.` to leave all of them where they are.
    pub fn indent(&self) -> f32 {
        let indent = if self.indent.is_nan() { 0. } else { self.indent.clamp(0., MAX_INDENT) };
        if self.indent_levels == 0 { 0. } else { indent }
    }

    /// Levels behind which rows are not moved any further.
    pub fn indent_levels(&self) -> usize {
        self.indent_levels.min(MAX_INDENT_LEVELS)
    }

    /// Columns to keep free for moving rows.
    pub fn indent_columns(&self) -> usize {
        (self.indent() * self.indent_levels() as f32).ceil() as usize
    }
}

impl Default for ScopesConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            wrap_ssh: true,
            wrap_nix: true,
            wrap_kubectl: true,
            wrap_docker: true,
            wrap_sudo: true,
            keepalive: true,
            ssh_exclude: Vec::new(),
            remote_integration: true,
            remote_exclude: Vec::new(),
            remote_remember_failures: true,
            remote_motd: true,
            container_integration: true,
            container_exclude: Vec::new(),
            indent: 0.75,
            indent_levels: 4,
        }
    }
}

/// Shells with an integration script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellKind {
    Bash,
    Zsh,
    Fish,
}

impl ShellKind {
    /// Shell from the program's file name.
    fn detect(program: &str) -> Option<Self> {
        let name = Path::new(program).file_name()?.to_str()?;
        match name.trim_start_matches('-') {
            "bash" => Some(Self::Bash),
            "zsh" => Some(Self::Zsh),
            "fish" => Some(Self::Fish),
            _ => None,
        }
    }

    fn enabled(self, config: &ShellIntegration) -> bool {
        match self {
            Self::Bash => config.bash,
            Self::Zsh => config.zsh,
            Self::Fish => config.fish,
        }
    }

    /// Environment variables whose value the injection passes on.
    fn forwarded_vars(self) -> &'static [&'static str] {
        match self {
            Self::Bash => &["ENV", "HISTFILE", "HOME"],
            Self::Zsh => &["ZDOTDIR"],
            Self::Fish => &["XDG_DATA_DIRS"],
        }
    }
}

/// Changes to the pty options that load the integration.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct Injection {
    /// Arguments replacing the shell's own, when they need to change.
    args: Option<Vec<String>>,

    /// Variables to add to the shell's environment.
    env: HashMap<String, String>,
}

/// Load the shell integration into the shell described by `pty`.
///
/// Call this only when the user did not ask for a command of their own with `-e`.
pub fn inject(config: &UiConfig, pty: &mut PtyOptions) {
    let env = |key: &str| std::env::var(key).ok();

    let (program, args, default_shell) = match config.shell() {
        Some(shell) => (shell.program().to_owned(), shell.args(), false),
        None => match env("SHELL") {
            Some(program) => (program, &[][..], true),
            None => {
                debug!("Shell integration: SHELL is not set, not injecting");
                return;
            },
        },
    };

    let Some(kind) = ShellKind::detect(&program) else {
        debug!("Shell integration: no integration for {program}");
        return;
    };

    // Values that are not UTF-8 cannot be passed on through the pty options.
    if let Some(var) = kind
        .forwarded_vars()
        .iter()
        .find(|var| std::env::var_os(var).is_some() && std::env::var(var).is_err())
    {
        warn!("Shell integration: {var} is not valid UTF-8, not injecting");
        return;
    }

    // On macOS the login shell is started through `login`, which only works without arguments.
    if cfg!(target_os = "macos") && default_shell && kind == ShellKind::Bash {
        debug!("Shell integration: not injecting into the macOS login bash");
        return;
    }

    let Some(injection) = prepare(&config.shell_integration, &program, args, &env) else {
        return;
    };

    debug!("Shell integration: injecting into {program}: {injection:?}");
    if let Some(args) = injection.args {
        pty.shell = Some(Shell::new(program, args));
    }
    pty.env.extend(injection.env);
    pty.env.extend(prompt_env(config, &env));
    pty.env.extend(scopes_env(&config.scopes));
    pty.env.extend(production_env(&config.production.rules(&config.status_bar)));
}

/// Variables telling the scripts when to ask before a command runs.
///
/// This only saves questions, all decisions are up to the terminal. So a pattern may match more here than
/// it does there.
fn production_env(rules: &Rules) -> HashMap<String, String> {
    let patterns = |patterns: &[String]| {
        let simple = |c: char| {
            let is_simple = c.is_ascii_alphanumeric() || "._@:/*?-".contains(c);
            if is_simple { c.to_ascii_lowercase() } else { '?' }
        };
        let patterns: Vec<String> =
            patterns.iter().map(|pattern| pattern.chars().map(simple).collect()).collect();
        // Empty means that they are not known, and this does not match anything.
        if patterns.is_empty() { "-".to_owned() } else { patterns.join(" ") }
    };
    HashMap::from([
        (ENV_PRODUCTION.into(), if rules.is_active() { "2" } else { "0" }.into()),
        (ENV_PRODUCTION_HOSTS.into(), patterns(&rules.hosts)),
        (ENV_PRODUCTION_CONTEXTS.into(), patterns(&rules.kube_contexts)),
    ])
}

/// Variables telling the scripts how to deal with shells started from the shell.
///
/// Like for the prompt all of them are always there.
fn scopes_env(config: &ScopesConfig) -> HashMap<String, String> {
    let flag = |enabled: bool| if enabled { "1" } else { "0" }.to_owned();
    let wrapped = [
        ("ssh", config.wrap_ssh),
        ("nix", config.wrap_nix),
        ("kubectl", config.wrap_kubectl),
        ("docker", config.wrap_docker),
        ("sudo", config.wrap_sudo),
        ("shell", true),
    ];
    let wrapped: Vec<_> =
        wrapped.into_iter().filter_map(|(name, is_on)| is_on.then_some(name)).collect();
    // A pattern with a space cannot match a host.
    let patterns = |patterns: &[String]| {
        let is_usable = |pattern: &&String| {
            !pattern.is_empty() && !pattern.contains(|c: char| c.is_whitespace() || c.is_control())
        };
        let patterns: Vec<_> = patterns.iter().filter(is_usable).map(String::as_str).collect();
        patterns.join(" ")
    };
    HashMap::from([
        (ENV_SCOPES.into(), flag(config.enabled)),
        (ENV_SCOPES_WRAP.into(), wrapped.join(" ")),
        (ENV_SCOPES_KEEPALIVE.into(), flag(config.keepalive)),
        (ENV_SCOPES_SSH_EXCLUDE.into(), patterns(&config.ssh_exclude)),
        (ENV_SCOPES_REMOTE.into(), flag(config.remote_integration)),
        (ENV_SCOPES_REMOTE_EXCLUDE.into(), patterns(&config.remote_exclude)),
        (ENV_SCOPES_REMOTE_REMEMBER.into(), flag(config.remote_remember_failures)),
        (ENV_SCOPES_REMOTE_MOTD.into(), flag(config.remote_motd)),
        (ENV_SCOPES_CONTAINERS.into(), flag(config.container_integration)),
        (ENV_SCOPES_CONTAINER_EXCLUDE.into(), patterns(&config.container_exclude)),
    ])
}

/// Variables telling the scripts what to do about the prompt.
///
/// All of them are always there, so that nothing is inherited from a Claritty this one was started
/// in.
fn prompt_env(config: &UiConfig, env: &dyn Fn(&str) -> Option<String>) -> HashMap<String, String> {
    let prompt = &config.prompt;
    let defaults = PromptConfig::default();

    let state = match env(ENV_PROMPT).as_deref() {
        Some("0") => "0",
        _ if prompt.managed => "managed",
        _ => "user",
    };
    let [r, g, b, _] = Theme::from_config(config).accent.to_array();
    let context_rows = config.blocks.enabled && config.blocks.context_rows;

    HashMap::from([
        (ENV_PROMPT.into(), state.into()),
        (ENV_PROMPT_SYMBOL.into(), prompt_symbol(&prompt.symbol, &defaults.symbol)),
        (ENV_PROMPT_SYMBOL_ROOT.into(), prompt_symbol(&prompt.symbol_root, &defaults.symbol_root)),
        (ENV_PROMPT_ACCENT.into(), format!("38;2;{r};{g};{b}")),
        // From the palette, so it follows changes of that.
        (ENV_PROMPT_ERROR.into(), "31".into()),
        (ENV_CONTEXT_ROWS.into(), if context_rows { "1" } else { "0" }.into()),
    ])
}

/// A symbol without anything that would upset a line editor.
fn prompt_symbol(symbol: &str, default: &str) -> String {
    let symbol: String =
        symbol.chars().filter(|c| !c.is_control()).take(MAX_SYMBOL_CHARS).collect();
    if symbol.trim().is_empty() { default.into() } else { symbol }
}

/// Work out the injection for `program` started with `args`, writing the scripts to disk.
///
/// `env` looks up Claritty's environment.
fn prepare(
    config: &ShellIntegration,
    program: &str,
    args: &[String],
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<Injection> {
    let kind = ShellKind::detect(program)?;
    if !config.enabled || !kind.enabled(config) || env(ENV_ENABLE).as_deref() == Some("0") {
        debug!("Shell integration: disabled for {kind:?}");
        return None;
    }

    let dir = match install_dir(env) {
        Ok(dir) => dir,
        Err(err) => {
            warn!("Shell integration: could not write the scripts: {err}");
            return None;
        },
    };

    plan(kind, program, args, &dir, env)
}

/// Work out the injection for a shell, with the scripts in `dir`.
fn plan(
    kind: ShellKind,
    program: &str,
    args: &[String],
    dir: &Path,
    env: &dyn Fn(&str) -> Option<String>,
) -> Option<Injection> {
    let Some(dir) = dir.to_str() else {
        warn!("Shell integration: {dir:?} is not valid UTF-8");
        return None;
    };

    let mut injection = Injection::default();
    let mut set = |key: &str, value: String| injection.env.insert(key.into(), value);
    set(ENV_DIR, dir.into());

    match kind {
        ShellKind::Zsh => {
            // Without startup files there is no `.zshenv` to put ZDOTDIR back.
            if has_short_flag(args, 'f') || args.iter().any(|arg| arg == "--no-rcs") {
                debug!("Shell integration: zsh started without startup files");
                return None;
            }

            set("ZDOTDIR", format!("{dir}/zsh"));
            if let Some(zdotdir) = env("ZDOTDIR") {
                set("CLARITTY_SI_ZDOTDIR", zdotdir);
            }
        },
        ShellKind::Bash => {
            let Some(bash) = BashArgs::parse(args) else {
                debug!("Shell integration: unsupported bash arguments {args:?}");
                return None;
            };

            set("ENV", format!("{dir}/claritty.bash"));
            set("CLARITTY_SI_BASH_INJECT", bash.flags);
            if let Some(original) = env("ENV") {
                set("CLARITTY_SI_BASH_ENV", original);
            }
            if let Some(rcfile) = bash.rcfile {
                set("CLARITTY_SI_BASH_RCFILE", rcfile);
            }

            // In POSIX mode bash defaults to ~/.sh_history.
            if env("HISTFILE").is_none() {
                let home = env("HOME")
                    .or_else(|| home::home_dir().and_then(|home| home.to_str().map(Into::into)));
                if let Some(home) = home {
                    set("HISTFILE", format!("{}/.bash_history", home.trim_end_matches('/')));
                    set("CLARITTY_SI_BASH_UNEXPORT_HISTFILE", "1".into());
                }
            }

            if let Some(system_bashrc) = system_bashrc(program, env) {
                set("CLARITTY_SI_BASH_SYS_BASHRC", system_bashrc.into());
            }

            injection.args = Some(bash.args);
        },
        ShellKind::Fish => {
            // Without config files the vendor file cannot put XDG_DATA_DIRS back.
            if has_short_flag(args, 'N') || args.iter().any(|arg| arg == "--no-config") {
                debug!("Shell integration: fish started without config files");
                return None;
            }

            match env("XDG_DATA_DIRS").filter(|dirs| !dirs.is_empty()) {
                Some(dirs) => set("XDG_DATA_DIRS", format!("{dir}:{dirs}")),
                None => {
                    set("XDG_DATA_DIRS", format!("{dir}:{DEFAULT_XDG_DATA_DIRS}"));
                    set("CLARITTY_SI_FISH_XDG_UNSET", "1".into())
                },
            };
            set("CLARITTY_SI_FISH_XDG_DIR", dir.into());
        },
    }

    Some(injection)
}

/// Whether a short option cluster in `args` (`-if`) contains `flag`.
fn has_short_flag(args: &[String], flag: char) -> bool {
    args.iter()
        .take_while(|arg| *arg != "--")
        .filter(|arg| arg.starts_with('-') && !arg.starts_with("--"))
        .any(|arg| arg.contains(flag))
}

/// Arguments for bash with the injection.
#[derive(Debug, PartialEq, Eq)]
struct BashArgs {
    /// Arguments to start bash with.
    args: Vec<String>,

    /// Startup options the script has to know about, `CLARITTY_SI_BASH_INJECT`.
    flags: String,

    /// `--rcfile` argument.
    rcfile: Option<String>,
}

impl BashArgs {
    /// Arguments for an interactive bash, `None` when the injection does not handle them.
    ///
    /// Anything that runs a command or a script, or changes the startup files in ways the
    /// injection does not replicate, is refused.
    fn parse(args: &[String]) -> Option<Self> {
        let mut parsed =
            Self { args: vec!["--posix".into()], flags: String::from("1"), rcfile: None };

        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--login" | "--noediting" => parsed.args.push(arg.clone()),
                "--norc" | "--noprofile" => {
                    parsed.flags.push(' ');
                    parsed.flags.push_str(arg);
                    parsed.args.push(arg.clone());
                },
                // The script sources it in place of ~/.bashrc.
                "--rcfile" | "--init-file" => parsed.rcfile = Some(args.next()?.clone()),
                short
                    if short.len() > 1
                        && short.starts_with('-')
                        && short[1..].chars().all(|flag| matches!(flag, 'i' | 'l')) =>
                {
                    parsed.args.push(arg.clone())
                },
                _ => return None,
            }
        }

        Some(parsed)
    }
}

/// System bashrc compiled into the bash executable `program`.
///
/// `Some("")` when it has none, `None` when that could not be found out.
fn system_bashrc(program: &str, env: &dyn Fn(&str) -> Option<String>) -> Option<&'static str> {
    let path = if program.contains('/') {
        PathBuf::from(program)
    } else {
        let path = env("PATH")?;
        std::env::split_paths(&path).map(|dir| dir.join(program)).find(|path| path.is_file())?
    };

    // Bash is a couple of megabytes; anything much larger is not a bash binary.
    let metadata = std::fs::metadata(&path).ok()?;
    if metadata.len() > 64 * 1024 * 1024 {
        return None;
    }
    let binary = std::fs::read(&path).ok()?;

    // Only an executable binary has the string in it; a wrapper script does not.
    const MAGICS: [&[u8]; 5] = [
        b"\x7fELF",
        b"\xcf\xfa\xed\xfe",
        b"\xce\xfa\xed\xfe",
        b"\xca\xfe\xba\xbe",
        b"\xbe\xba\xfe\xca",
    ];
    if !MAGICS.iter().any(|magic| binary.starts_with(magic)) {
        return None;
    }

    let found = SYSTEM_BASHRCS.into_iter().find(|candidate| {
        let needle = [candidate.as_bytes(), b"\0"].concat();
        binary.windows(needle.len()).any(|window| window == needle)
    });
    Some(found.unwrap_or(""))
}

/// Write the scripts to a private per-user directory and return it.
///
/// The directory is named after a hash of the scripts, so Claritty versions running side by side
/// do not overwrite each other's scripts.
#[cfg(unix)]
fn install_dir(env: &dyn Fn(&str) -> Option<String>) -> io::Result<PathBuf> {
    let base = base_dir(env)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no runtime or cache directory"))?;
    install(&base)
}

#[cfg(not(unix))]
fn install_dir(_env: &dyn Fn(&str) -> Option<String>) -> std::io::Result<PathBuf> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "shell integration needs unix"))
}

/// `$XDG_RUNTIME_DIR`, or the cache directory when it is not set.
///
/// The runtime directory is private to the user by specification. The cache directory is in
/// the user's home. Either way the shared temporary directory is avoided.
#[cfg(unix)]
fn base_dir(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let absolute = |dir: String| Some(PathBuf::from(dir)).filter(|dir| dir.is_absolute());

    if let Some(runtime) = env("XDG_RUNTIME_DIR").and_then(absolute).filter(|dir| dir.is_dir()) {
        return Some(runtime);
    }

    let cache = env("XDG_CACHE_HOME")
        .and_then(absolute)
        .or_else(|| env("HOME").and_then(absolute).map(|home| home.join(".cache")))?;
    fs::create_dir_all(&cache).ok()?;
    Some(cache)
}

/// Write the scripts below `base` and return the directory holding them.
#[cfg(unix)]
fn install(base: &Path) -> io::Result<PathBuf> {
    let root = base.join("claritty");
    private_dir(&root)?;

    let dir = root.join(format!("shell-integration-{:016x}", scripts_hash()));
    private_dir(&dir)?;

    for (name, contents) in FILES {
        let path = dir.join(name);
        // The parents are inside the private directory, so they can be created as usual.
        if let Some(parent) = path.parent() {
            DirBuilder::new().recursive(true).mode(0o700).create(parent)?;
        }
        write_if_changed(&path, contents.as_bytes())?;
    }

    // Compressing takes a few milliseconds and the name of the directory stands for what goes in, so
    // this is done once. Without it the integration stays on this side of ssh.
    let path = dir.join("carry");
    if !path.is_file()
        && let Err(err) = carry::build().and_then(|carry| write_if_changed(&path, carry.as_bytes()))
    {
        warn!("Shell integration: could not prepare it for other hosts: {err}");
    }

    Ok(dir)
}

/// Make sure `path` is a directory only the current user can get into.
///
/// It is created when missing. An existing one that is a symlink or belongs to someone else is
/// refused rather than used.
#[cfg(unix)]
fn private_dir(path: &Path) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Err(err) if err.kind() != io::ErrorKind::AlreadyExists => return Err(err),
        _ => (),
    }

    let metadata = fs::symlink_metadata(path)?;
    let euid = unsafe { libc::geteuid() };
    if !metadata.file_type().is_dir() || metadata.uid() != euid {
        let message = format!("{path:?} is not a directory owned by the current user");
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, message));
    }

    if metadata.mode() & 0o077 != 0 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }

    Ok(())
}

/// Replace `path` with `contents` unless it already has them, without readers ever seeing a
/// partly written file.
#[cfg(unix)]
fn write_if_changed(path: &Path, contents: &[u8]) -> io::Result<()> {
    if fs::read(path).is_ok_and(|current| current == contents) {
        return Ok(());
    }

    let name = path.file_name().and_then(|name| name.to_str()).unwrap_or("script");
    let temp = path.with_file_name(format!(".{name}.{}.tmp", std::process::id()));
    let _ = fs::remove_file(&temp);

    let result = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)
        .and_then(|mut file| file.write_all(contents))
        .and_then(|_| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// FNV-1a over the names and contents of the scripts, with those for other hosts.
#[cfg(unix)]
fn scripts_hash() -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for (name, contents) in FILES.into_iter().chain(carry::SOURCES) {
        for byte in name.bytes().chain([0]).chain(contents.bytes()).chain([0]) {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    hash
}
