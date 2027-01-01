//! Command lines put at the prompt.
//!
//! Terminal output is untrusted, and so are the names of files. All text that goes to the shell
//! from here is a fixed template, or one from the user's configuration, with a single path
//! quoted by [`quote`] and numbers. The layer lets two of the fixed templates run, `cd` and `ls -l`.
//! Commands for resources of Kubernetes are in [`kube`](super::kube).
//!
//! Paths are as short as [`Place`] can make them.

use std::path::{Component, Path, PathBuf};

use log::warn;

use alacritty_terminal::term::Term;

use crate::claritty::overlay::links::entity::Position;
use crate::claritty::overlay::links::is_local;

/// Directories above the shell's own that are written as `..`.
const MAX_PARENTS: usize = 3;

/// Quote text as one word for POSIX shells and fish.
///
/// Within single quotes POSIX shells take everything literally. fish still replaces `\\` and
/// `\'`, so backslashes go outside of the quotes like single quotes do.
pub fn quote(text: &str) -> String {
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('\'');
    for c in text.chars() {
        match c {
            '\'' => quoted.push_str("'\\''"),
            '\\' => quoted.push_str("'\\\\'"),
            c => quoted.push(c),
        }
    }
    quoted.push('\'');
    quoted
}

/// Where the shell is that reads the command lines, as far as that is known.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Place {
    /// Working directory of the shell.
    directory: Option<PathBuf>,
    /// What `~` stands for there. On this machine only if it is the home directory of the
    /// terminal as well.
    home: Option<PathBuf>,
}

impl Place {
    /// The shell whose prompt is showing. `home` is the home directory of the terminal.
    pub fn of<T>(terminal: &Term<T>, local_host: Option<&str>, home: Option<&Path>) -> Self {
        let directory = terminal.working_directory();
        let directory = directory.filter(|dir| is_local(dir.host.as_deref(), local_host));
        let Some(directory) = directory else { return Self::default() };
        let home = home.filter(|home| terminal.shell_home().map(Path::new) == Some(home));
        Self { directory: Some(directory.path.clone()), home: home.map(Path::to_owned) }
    }

    /// The shell whose prompt is showing, for paths on the machine it is on.
    pub fn of_remote<T>(terminal: &Term<T>) -> Self {
        let directory = terminal.working_directory().map(|directory| directory.path.clone());
        Self { directory, home: terminal.shell_home().map(Into::into) }
    }

    /// The path relative to the working directory, if it is there or below.
    fn below(&self, path: &str) -> Option<String> {
        let relative = strip(path, self.directory.as_deref()?)?;
        Some(match relative.chars().next() {
            None => ".".into(),
            // These would be options, or an entry of the directory stack in zsh.
            Some('-' | '+') => format!("./{relative}"),
            Some(_) => relative,
        })
    }

    /// `..` for a directory that is not far above the working directory.
    fn parents(&self, path: &str) -> Option<String> {
        let directory = self.directory.as_deref().filter(|directory| is_plain(directory))?;
        let mut above = directory.ancestors().enumerate().skip(1).take(MAX_PARENTS);
        let (levels, _) = above.find(|(_, above)| *above == Path::new(path))?;
        Some(vec![".."; levels].join("/"))
    }

    /// A path starting with `~`, which is not quoted as the shell has to replace it.
    fn below_home(&self, path: &str) -> Option<String> {
        // Nothing gets shorter if this is the root.
        let home = self.home.as_deref().filter(|home| home.parent().is_some())?;
        let rest = strip(path, home)?;
        Some(if rest.is_empty() { "~".into() } else { format!("~/{}", quote(&rest)) })
    }

    /// How to name a path for any program, not quoted yet.
    pub fn name(&self, path: &str) -> String {
        self.below(path).unwrap_or_else(|| path.into())
    }

    /// Command line that changes to a directory.
    ///
    /// Only `cd` gets paths with `..`: it goes back the way the shell came if there was a symbolic
    /// link on it, while other programs end up elsewhere.
    pub fn change_directory(&self, path: &str) -> String {
        let below = self.below(path).map(|path| quote(&path));
        let path = below
            .or_else(|| self.parents(path))
            .or_else(|| self.below_home(path))
            .unwrap_or_else(|| quote(path));
        format!("cd {path}")
    }
}

/// Command line that opens a file with the editor of the shell it is put into, on another machine.
pub fn edit_there(path: &str, position: Option<Position>) -> String {
    let line = position.map(|position| format!("+{} ", position.line)).unwrap_or_default();
    format!("${{EDITOR:-vi}} {line}{}", quote(path))
}

/// A command line that most shells keep out of their history: bash with `ignorespace` in
/// `HISTCONTROL`, zsh with `HIST_IGNORE_SPACE`, and fish always.
pub fn unrecorded(line: String) -> String {
    format!(" {line}")
}

/// Whether a path is absolute and names every directory on its way.
fn is_plain(path: &Path) -> bool {
    path.is_absolute() && !path.components().any(|component| component == Component::ParentDir)
}

/// The part of a path behind a directory it is in, empty if it is that directory.
fn strip(path: &str, directory: &Path) -> Option<String> {
    let path = Path::new(path);
    let rest = path.strip_prefix(directory).ok()?;
    (is_plain(path) && is_plain(directory)).then(|| rest.to_str().map(Into::into))?
}

/// How to open a file in the user's editor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Editor {
    /// Command line with `{path}`, `{line}` and `{column}`.
    Template(String),
    /// Command to which the position and path are added, in the way that editor wants them.
    Command(String),
}

impl Editor {
    /// Use the `links.editor` option, otherwise what the environment asks for.
    ///
    /// `shell` is the shell's program, which has to understand the result.
    pub fn new(option: Option<&str>, environment: Option<String>, shell: Option<&str>) -> Self {
        match option.map(str::trim).filter(|option| !option.is_empty()) {
            Some(option) if !option.contains("{path}") => return Self::Command(option.into()),
            Some(option) if is_safe_template(option) => return Self::Template(option.into()),
            Some(option) => warn!("Ignoring links.editor {option:?}: {{path}} must not be quoted"),
            None => (),
        }

        // The variables may only be set in the shell's startup files.
        let is_fish = shell.and_then(program_name).is_some_and(|name| name == "fish");
        let fallback = if is_fish { "$EDITOR" } else { "${EDITOR:-vi}" };
        Self::Command(environment.unwrap_or_else(|| fallback.into()))
    }

    /// `$VISUAL` or `$EDITOR`.
    pub fn from_environment() -> Option<String> {
        ["VISUAL", "EDITOR"]
            .iter()
            .filter_map(|name| std::env::var(name).ok())
            .find(|editor| !editor.trim().is_empty())
    }

    /// Command line that opens a file.
    pub fn command_line(&self, path: &str, position: Option<Position>) -> String {
        let command = match self {
            Self::Template(template) => {
                let (line, column) = position.map_or((1, 1), |p| (p.line, p.column.unwrap_or(1)));
                // The path goes last, so nothing in it is replaced.
                return template
                    .replace("{line}", &line.to_string())
                    .replace("{column}", &column.to_string())
                    .replace("{path}", &quote(path));
            },
            Self::Command(command) => command.trim(),
        };

        let Some(Position { line, column }) = position else {
            return format!("{command} {}", quote(path));
        };
        let colons = column.map(|column| format!(":{column}")).unwrap_or_default();

        match command.split_whitespace().next().and_then(program_name).unwrap_or_default() {
            "vim" | "nvim" | "gvim" if column.is_some() => {
                let column = column.unwrap_or(1);
                format!("{command} '+call cursor({line},{column})' {}", quote(path))
            },
            "nano" => {
                let column = column.map(|column| format!(",{column}")).unwrap_or_default();
                format!("{command} +{line}{column} {}", quote(path))
            },
            "emacs" | "emacsclient" | "kak" | "micro" => {
                format!("{command} +{line}{colons} {}", quote(path))
            },
            "code" | "code-insiders" | "codium" | "vscodium" | "cursor" | "windsurf" => {
                format!("{command} -g {}", quote(&format!("{path}:{line}{colons}")))
            },
            "hx" | "helix" | "zed" | "zeditor" | "subl" => {
                format!("{command} {}", quote(&format!("{path}:{line}{colons}")))
            },
            _ => format!("{command} +{line} {}", quote(path)),
        }
    }
}

/// File name of a program, without the extension it has on Windows.
fn program_name(program: &str) -> Option<&str> {
    let name = Path::new(program).file_name()?.to_str()?;
    Some(name.strip_suffix(".exe").unwrap_or(name))
}

/// Whether a quoted path stays one word where the template puts it.
///
/// That is not so within quotes, or after characters that change what a quote means.
fn is_safe_template(template: &str) -> bool {
    let mut quote = None;
    let mut previous = None;
    let mut chars = template.char_indices();
    while let Some((i, c)) = chars.next() {
        if template[i..].starts_with("{path}")
            && (quote.is_some() || matches!(previous, Some('$' | '\\')))
        {
            return false;
        }
        match (quote, c) {
            (None | Some('"'), '\\') => {
                // Skip what is escaped, but not the start of a placeholder.
                if !template[i + 1..].starts_with('{') {
                    chars.next();
                }
            },
            (None, '\'' | '"' | '`') => quote = Some(c),
            (Some(open), c) if open == c => quote = None,
            _ => (),
        }
        previous = Some(c);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOSTILE: [&str; 9] = [
        "/tmp/a b",
        "/tmp/it's",
        "/tmp/$(touch x) `id` $HOME",
        "/tmp/a\\'b; reboot; '",
        "/tmp/back\\slash\\",
        "/tmp/\"double\" !! *?[a]",
        "/tmp/{path}{line}",
        "/tmp/''\\\\''",
        "/tmp/ünï ~ # & | < >",
    ];

    fn place(directory: &str, home: Option<&str>) -> Place {
        Place { directory: Some(directory.into()), home: home.map(Into::into) }
    }

    #[test]
    fn directories_are_changed_to_by_the_shortest_path() {
        let cd = |path| place("/home/me/src/a", Some("/home/me")).change_directory(path);
        // Below the working directory.
        assert_eq!(cd("/home/me/src/a/docs"), "cd 'docs'");
        assert_eq!(cd("/home/me/src/a/src/bin"), "cd 'src/bin'");
        assert_eq!(cd("/home/me/src/a/my files/it's"), r"cd 'my files/it'\''s'");
        assert_eq!(cd("/home/me/src/a/$(x)"), "cd '$(x)'");
        assert_eq!(cd("/home/me/src/a/~"), "cd '~'");
        assert_eq!(cd("/home/me/src/a/-"), "cd './-'");
        assert_eq!(cd("/home/me/src/a/-P/x"), "cd './-P/x'");
        assert_eq!(cd("/home/me/src/a/+1"), "cd './+1'");
        assert_eq!(cd("/home/me/src/a/x/-y"), "cd 'x/-y'");
        assert_eq!(cd("/home/me/src/a"), "cd '.'");
        // Above it, which includes the home directory.
        assert_eq!(cd("/home/me/src"), "cd ..");
        assert_eq!(cd("/home/me"), "cd ../..");
        assert_eq!(cd("/home"), "cd ../../..");
        assert_eq!(cd("/"), "cd '/'");
        // In the home directory.
        assert_eq!(cd("/home/me/src/ab"), "cd ~/'src/ab'");
        assert_eq!(cd("/home/me/my files"), "cd ~/'my files'");
        assert_eq!(cd("/home/me/it's"), r"cd ~/'it'\''s'");
        assert_eq!(cd("/home/me/-x"), "cd ~/'-x'");
        assert_eq!(place("/srv", Some("/home/me")).change_directory("/home/me"), "cd ~");
        // Anywhere else.
        assert_eq!(cd("/home/meow"), "cd '/home/meow'");
        assert_eq!(cd("/srv/a b"), "cd '/srv/a b'");
        // Not as short as it could be, but right.
        assert_eq!(cd("/home/me/src/a/../b"), "cd '/home/me/src/a/../b'");
        assert_eq!(place("/a/../b", None).change_directory("/a"), "cd '/a'");
    }

    #[test]
    fn unknown_places_need_absolute_paths() {
        let unknown = Place::default();
        assert_eq!(unknown.change_directory("/home/me/x"), "cd '/home/me/x'");
        assert_eq!(unknown.name("/home/me/x"), "/home/me/x");
        assert_eq!(place("/srv", None).change_directory("/home/me/x"), "cd '/home/me/x'");
        assert_eq!(place("/srv", Some("/")).change_directory("/x/y"), "cd '/x/y'");
    }

    #[test]
    fn other_programs_get_no_parents_and_no_home() {
        let place = place("/home/me/src", Some("/home/me"));
        assert_eq!(place.name("/home/me/src/a b"), "a b");
        assert_eq!(place.name("/home/me/src/-rf"), "./-rf");
        assert_eq!(place.name("/home/me/src/+q"), "./+q");
        assert_eq!(place.name("/home/me/src"), ".");
        assert_eq!(place.name("/home/me"), "/home/me");
        assert_eq!(place.name("/home/me/x"), "/home/me/x");
    }

    #[test]
    fn places_of_shells() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::Config;
        use alacritty_terminal::term::test::TermSize;
        use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

        let place_after = |text: &str| {
            let mut term = Term::new(Config::default(), &TermSize::new(20, 5), VoidListener);
            Processor::<StdSyncHandler>::new().advance(&mut term, text.as_bytes());
            Place::of(&term, Some("box"), Some(Path::new("/home/me")))
        };
        let home = |home: &str| format!("\x1b]133;P;k=e;env=home={home}\x07");
        let here = "\x1b]7;file://box/srv\x07";

        assert_eq!(place_after(""), Place::default());
        assert_eq!(place_after(here), place("/srv", None));
        assert_eq!(
            place_after(&(here.to_owned() + &home("/home/me"))),
            place("/srv", Some("/home/me"))
        );
        // Another user.
        assert_eq!(place_after(&(here.to_owned() + &home("/root"))), place("/srv", None));
        // Another host, with the same directories.
        let there = "\x1b]7;file://there/srv\x07".to_owned() + &home("/home/me");
        assert_eq!(place_after(&there), Place::default());
    }

    fn at(line: u32, column: Option<u32>) -> Option<Position> {
        Some(Position { line, column })
    }

    #[test]
    fn quoting() {
        assert_eq!(quote("/tmp/x"), "'/tmp/x'");
        assert_eq!(quote("it's"), r"'it'\''s'");
        assert_eq!(quote(r"a\b"), r"'a'\\'b'");
        assert_eq!(quote("$(x) `y` \"z\""), "'$(x) `y` \"z\"'");
    }

    /// How fish reads a word made of single quotes and escapes.
    fn read_fish(word: &str) -> Option<String> {
        let mut result = String::new();
        let mut quoted = false;
        let mut chars = word.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\'' => quoted = !quoted,
                '\\' if !quoted || matches!(chars.peek(), Some('\\' | '\'')) => {
                    result.push(chars.next()?);
                },
                c if quoted => result.push(c),
                _ => return None,
            }
        }
        (!quoted).then_some(result)
    }

    #[test]
    fn fish_reads_back_what_was_quoted() {
        for path in HOSTILE {
            assert_eq!(read_fish(&quote(path)).as_deref(), Some(path));
        }
    }

    #[cfg(unix)]
    #[test]
    fn sh_reads_back_what_was_quoted() {
        for path in HOSTILE {
            let script = format!("printf %s {}", quote(path));
            let output = std::process::Command::new("sh").args(["-c", &script]).output().unwrap();
            assert_eq!(String::from_utf8(output.stdout).unwrap(), path);
        }
    }

    #[test]
    fn editors() {
        let table = [
            ("vi", at(12, Some(5)), "vi +12 '/a b'"),
            ("nvim", at(12, None), "nvim +12 '/a b'"),
            ("nvim", at(12, Some(5)), "nvim '+call cursor(12,5)' '/a b'"),
            ("/usr/bin/vim -p", at(12, Some(5)), "/usr/bin/vim -p '+call cursor(12,5)' '/a b'"),
            ("nano", at(12, Some(5)), "nano +12,5 '/a b'"),
            ("emacsclient -t", at(12, Some(5)), "emacsclient -t +12:5 '/a b'"),
            ("code --wait", at(12, Some(5)), "code --wait -g '/a b:12:5'"),
            ("code", at(12, None), "code -g '/a b:12'"),
            ("code", None, "code '/a b'"),
            ("hx", at(12, Some(5)), "hx '/a b:12:5'"),
            ("ed", at(12, Some(5)), "ed +12 '/a b'"),
        ];
        for (editor, position, expected) in table {
            let editor = Editor::Command(editor.into());
            assert_eq!(editor.command_line("/a b", position), expected);
        }
    }

    #[test]
    fn editor_templates() {
        let template = |template: &str| Editor::new(Some(template), Some("env".into()), None);

        let editor = template("ed {path}:{line}:{column}");
        assert_eq!(editor.command_line("/a b", at(3, None)), "ed '/a b':3:1");
        assert_eq!(editor.command_line("/{line}", None), "ed '/{line}':1:1");
        assert_eq!(template("nvim"), Editor::Command("nvim".into()));
        assert!(matches!(template("ed 'x' \"\\\"\" {path}"), Editor::Template(_)));

        // Quoted placeholders would let the path escape its quotes.
        for bad in
            ["ed '{path}'", "ed \"{path}:{line}\"", "ed `x {path}`", "ed ${path}", "ed \\{path}"]
        {
            assert_eq!(template(bad), Editor::Command("env".into()), "{bad}");
        }
    }

    #[test]
    fn editor_fallback() {
        let fallback = |shell| Editor::new(None, None, shell).command_line("/x", None);
        assert_eq!(fallback(Some("/bin/zsh")), "${EDITOR:-vi} '/x'");
        assert_eq!(fallback(None), "${EDITOR:-vi} '/x'");
        assert_eq!(fallback(Some("/usr/bin/fish")), "$EDITOR '/x'");
    }
}
