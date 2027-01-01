//! Understanding command lines, as far as helpers need it.
//!
//! This is not a shell. It understands a single plain command, and that with two things around it
//! which do not change what a line of its output means: `cd` in front, and filters behind that
//! only drop lines. Everything else is given up on, and words whose value only the shell knows are
//! marked as such.

use std::path::{Component, Path, PathBuf};

use super::text::relative;

/// Commands which run the one that follows, when used without options.
const WRAPPERS: &[&str] =
    &["builtin", "command", "exec", "nocorrect", "noglob", "nohup", "sccache", "time"];

/// A single command with its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCommand {
    /// Variables set for this command.
    pub variables: Vec<(String, String)>,
    /// The program as it was typed, possibly with its path.
    pub program: String,
    pub arguments: Vec<Word>,
    /// Arguments of `cd` in front of the command, which runs where they lead.
    pub directories: Vec<Word>,
    /// Set if the output does not go to the terminal directly, but through filters.
    pub pipe: Option<Kept>,
    /// Set if it ran as another user: `sudo` with its options.
    pub sudo: Option<Vec<String>>,
    /// The program is `kubectl`, or something the configuration says is like it.
    pub is_kubectl: bool,
}

/// Which lines of the output filters let through. Those are not changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kept {
    /// All of them, or as many from the start. What was printed above a line is still there.
    Start,
    /// As many from the end. What was above the first of them is not there.
    End,
    /// Any of them, in any order.
    Some,
}

/// An argument after the shell removed the quotes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    /// The shell replaces a part of it (variables, globs, command substitutions), possibly with
    /// several words.
    pub opaque: bool,
    /// Starts with an unquoted `~/` or is `~`, meaning the home directory.
    pub home: bool,
}

impl ParsedCommand {
    /// Parse a command line, `alias` being what its first word stands for.
    ///
    /// `None` if there is more to it than one command which prints to the terminal, apart from
    /// `cd` and filters.
    pub fn new(command: &str, alias: Option<&str>) -> Option<Self> {
        let expanded = alias.map(|alias| {
            let command = command.trim_start();
            format!("{alias}{}", &command[first_word(command).len()..])
        });
        let mut commands = split(expanded.as_deref().unwrap_or(command))?;

        // The last pipeline, and what is in front of it.
        let last = commands.len() - 1;
        let first = commands[..last].iter().rposition(|command| command.then == Then::Next);
        let mut pipeline = commands.split_off(first.map_or(0, |index| index + 1)).into_iter();
        let command = pipeline.next()?;
        let mut pipe = None;
        for command in pipeline {
            pipe = pipe.max(Some(filter(&command.words)?));
        }
        let directories: Option<Vec<_>> = commands
            .into_iter()
            .map(|command| changed_directory(command.words).filter(|_| command.then == Then::Next))
            .collect();

        let parsed = Self::simple(command.words)?;
        Some(Self { directories: directories?, pipe, ..parsed })
    }

    /// Understand the words of a single command.
    fn simple(words: Vec<Word>) -> Option<Self> {
        let mut words = words.into_iter().peekable();
        let mut variables = Vec::new();
        let mut sudo = None;

        loop {
            let word = words.next()?;
            if word.opaque || word.home {
                return None;
            }
            if let Some((name, value)) = assignment(&word.text) {
                variables.push((name.to_owned(), value.to_owned()));
                continue;
            }

            match word.text.as_str() {
                "sudo" | "doas" => {
                    let used = sudo.insert(vec![word.text.clone()]);
                    while let Some(option) = words.next_if(|word| word.text.starts_with('-')) {
                        used.push(option.text.clone());
                        match option.text.as_str() {
                            "-u" | "-g" => drop(words.next()?),
                            "-E" | "-H" | "-k" | "-n" | "-S" => (),
                            "--" => break,
                            // It may be a shell or another directory.
                            _ => return None,
                        }
                    }
                },
                // `nix develop .#shell -c command`
                "nix" => {
                    words.next().filter(|word| matches!(&*word.text, "develop" | "shell"))?;
                    loop {
                        match words.next()?.text.as_str() {
                            "-c" | "--command" => break,
                            "--impure" | "--offline" | "--quiet" | "-L" => (),
                            option if option.starts_with('-') => return None,
                            _ => (),
                        }
                    }
                },
                "env" => (),
                wrapper if WRAPPERS.contains(&wrapper) => (),
                _ => {
                    let program = word.text;
                    let arguments = words.collect();
                    let directories = Vec::new();
                    let mut parsed = Self {
                        variables,
                        program,
                        arguments,
                        directories,
                        pipe: None,
                        sudo,
                        is_kubectl: false,
                    };
                    parsed.is_kubectl = parsed.name() == "kubectl";
                    return Some(parsed);
                },
            }
            if words.peek()?.text.starts_with('-') {
                return None;
            }
        }
    }

    /// The same command with an alias in place of its program.
    ///
    /// Only for commands behind `cd`, others have theirs expanded from the start.
    pub fn with_alias(self, alias: &str) -> Option<Self> {
        let mut expanded = Self::new(alias, None)?;
        if !expanded.directories.is_empty() || expanded.pipe.is_some() {
            return None;
        }
        expanded.variables.splice(0..0, self.variables);
        expanded.arguments.extend(self.arguments);
        expanded.sudo = self.sudo.or(expanded.sudo);
        Some(Self { directories: self.directories, pipe: self.pipe, ..expanded })
    }

    /// The directory it ran in, for a shell in `directory`.
    ///
    /// Like shells do this goes by names only: `..` after a symbolic link leads back to where the
    /// link is.
    pub fn directory(&self, directory: Option<PathBuf>, home: Option<&str>) -> Option<PathBuf> {
        if self.directories.is_empty() {
            return directory;
        }
        let mut path = directory.unwrap_or_default();
        for word in &self.directories {
            match word.text.strip_prefix('~').filter(|_| word.home) {
                Some(rest) => path = Path::new(home?).join(rest.trim_start_matches('/')),
                None => path.push(&word.text),
            }
        }
        let mut simple = PathBuf::new();
        for component in path.components() {
            match component {
                Component::ParentDir => drop(simple.pop()),
                component => simple.push(component),
            }
        }
        simple.is_absolute().then_some(simple)
    }

    /// Name of the program without its path.
    pub fn name(&self) -> &str {
        self.program.rsplit('/').next().unwrap_or_default()
    }

    /// Value of a variable set for the command.
    pub fn variable(&self, name: &str) -> Option<&str> {
        self.variables.iter().rev().find(|(other, _)| other == name).map(|(_, value)| &**value)
    }
}

impl Word {
    /// The path this argument stands for.
    pub fn path(&self) -> String {
        match (self.home, self.text.as_str()) {
            (true, "~") => "~/".into(),
            (true, path) => path.into(),
            (false, path) => relative(path),
        }
    }

    /// Whether this can be the start of a path that a program found below the argument.
    pub fn leads_to(&self, path: &str) -> bool {
        if self.opaque || self.home {
            return self.opaque || path.starts_with('/');
        }
        let rest = path.strip_prefix(self.text.as_str());
        rest.is_some_and(|rest| {
            rest.is_empty() || rest.starts_with('/') || self.text.ends_with('/')
        })
    }
}

/// The first word of a command line as it was typed, which is the one that can be an alias.
pub fn first_word(command: &str) -> &str {
    let command = command.trim_start();
    let end = command.find(|c: char| c.is_whitespace() || ";|&<>()".contains(c));
    &command[..end.unwrap_or(command.len())]
}

/// Split `NAME=value`.
fn assignment(word: &str) -> Option<(&str, &str)> {
    let (name, value) = word.split_once('=')?;
    let valid = !name.starts_with(|c: char| c.is_ascii_digit())
        && !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    valid.then_some((name, value))
}

/// One command of a command line, and what follows it.
struct Simple {
    words: Vec<Word>,
    then: Then,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Then {
    /// The end of the line, or `;` or `&&` with another command.
    Next,
    Pipe,
}

/// Split a command line into commands and their words.
///
/// `None` for everything else a shell can do, and for output that does not go to the terminal.
fn split(command: &str) -> Option<Vec<Simple>> {
    let mut commands = Vec::new();
    let mut words = Vec::new();
    let mut word: Option<Word> = None;
    // The next word is the target of a redirection.
    let mut redirection = false;
    let mut chars = command.trim_end().chars().peekable();

    while let Some(c) = chars.next() {
        // Redirecting errors does not change what is printed otherwise.
        if c == '>' && word.as_ref().is_some_and(|word| word.text == "2" && !word.opaque) {
            word = None;
            chars.next_if_eq(&'>');
            if chars.next_if_eq(&'&').is_some() {
                chars.next_if(|c| c.is_ascii_digit() || *c == '-')?;
            } else {
                redirection = true;
            }
            continue;
        }

        let then = match c {
            ' ' | '\t' => {
                if let Some(word) = word.take()
                    && !std::mem::take(&mut redirection)
                {
                    words.push(word);
                }
                continue;
            },
            ';' => Some(Then::Next),
            '&' => Some(chars.next_if_eq(&'&').map(|_| Then::Next)?),
            '|' if chars.peek() == Some(&'|') => return None,
            '|' => {
                // `|&` includes errors.
                chars.next_if_eq(&'&');
                Some(Then::Pipe)
            },
            '\n' | '\r' | '(' | ')' | '<' | '>' | '`' => return None,
            // A comment, or not, depending on the shell and its options.
            '#' if word.is_none() => return None,
            _ => None,
        };
        if let Some(then) = then {
            words.extend(word.take().filter(|_| !std::mem::take(&mut redirection)));
            if words.is_empty() {
                return None;
            }
            commands.push(Simple { words: std::mem::take(&mut words), then });
            continue;
        }

        let is_start = word.is_none();
        let current = word.get_or_insert_default();
        match c {
            '\\' => match chars.next()? {
                // A continued line.
                '\n' if is_start => word = None,
                '\n' => (),
                c => current.text.push(c),
            },
            '\'' => loop {
                match chars.next()? {
                    '\'' => break,
                    c => current.text.push(c),
                }
            },
            '"' => loop {
                match chars.next()? {
                    '"' => break,
                    '\\' => match chars.next()? {
                        '\n' => (),
                        c @ ('"' | '\\' | '$' | '`') => current.text.push(c),
                        c => current.text.extend(['\\', c]),
                    },
                    c => {
                        current.opaque |= matches!(c, '$' | '`');
                        current.text.push(c);
                    },
                }
            },
            '~' if is_start => {
                current.text.push('~');
                match chars.peek() {
                    None | Some(' ' | '\t' | '/') => current.home = true,
                    // Home directory of another user, or something only zsh knows.
                    Some(_) => current.opaque = true,
                }
            },
            '$' | '*' | '?' | '[' | '{' => {
                current.opaque = true;
                current.text.push(c);
            },
            c => current.text.push(c),
        }
    }

    words.extend(word.filter(|_| !redirection));
    if !words.is_empty() {
        commands.push(Simple { words, then: Then::Next });
    }
    // Nothing follows the last pipe.
    commands.last().filter(|last| last.then == Then::Next)?;
    Some(commands)
}

/// What a filter lets through, `None` if it does anything but drop whole lines.
fn filter(words: &[Word]) -> Option<Kept> {
    let (program, arguments) = words.split_first()?;
    if program.opaque || program.home {
        return None;
    }
    let is_plain = arguments.iter().all(|word| !word.opaque);
    let mut options = arguments.iter().map(|word| word.text.as_str());

    match program.text.rsplit('/').next().unwrap_or_default() {
        "cat" => options.all(|option| matches!(option, "-" | "-u")).then_some(Kept::Start),
        "tee" => {
            let mut options = options.filter(|option| option.starts_with('-'));
            options.all(|option| matches!(option, "-a" | "--append" | "-i")).then_some(Kept::Start)
        },
        "head" => (is_plain && only_counts(options)).then_some(Kept::Start),
        "tail" => (is_plain && only_counts(options)).then_some(Kept::End),
        // It may repaint lines when scrolling back, after which some are there twice.
        "less" => options
            .all(|option| {
                option.strip_prefix('-').is_some_and(|flags| {
                    !flags.is_empty() && flags.chars().all(|flag| "EFKQRXeiq".contains(flag))
                })
            })
            .then_some(Kept::Some),
        "sort" => options
            .all(|option| {
                option.strip_prefix('-').is_some_and(|flags| {
                    !flags.is_empty() && flags.chars().all(|flag| "Vfhnru".contains(flag))
                })
            })
            .then_some(Kept::Some),
        "uniq" => arguments.is_empty().then_some(Kept::Some),
        "grep" | "egrep" | "fgrep" => only_a_pattern(arguments).then_some(Kept::Some),
        _ => None,
    }
}

/// Whether all options of `head` or `tail` say how many lines there are.
fn only_counts<'a>(mut options: impl Iterator<Item = &'a str>) -> bool {
    let is_count = |text: &str| {
        let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
        !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
    };
    while let Some(option) = options.next() {
        let count = match option {
            "-n" | "--lines" => options.next(),
            _ => option
                .strip_prefix("--lines=")
                .or(option.strip_prefix("-n"))
                .or(option.strip_prefix('-')),
        };
        if !count.is_some_and(is_count) {
            return false;
        }
    }
    true
}

/// Whether `grep` reads its input, and prints the lines it finds and nothing else.
fn only_a_pattern(arguments: &[Word]) -> bool {
    let (mut patterns, mut operands) = (0, 0);
    let mut arguments = arguments.iter();
    while let Some(argument) = arguments.next() {
        let text = argument.text.as_str();
        if text == "--" {
            operands += arguments.by_ref().count();
        } else if let Some(option) = text.strip_prefix("--") {
            let known = ["extended-regexp", "fixed-strings", "ignore-case", "invert-match"];
            if !known.contains(&option) && option != "line-buffered" && !option.starts_with("color")
            {
                return false;
            }
        } else if let Some(flags) = text.strip_prefix('-').filter(|flags| !flags.is_empty()) {
            let (flags, has_pattern) = match flags.strip_suffix('e') {
                Some(flags) => (flags, true),
                None => (flags, false),
            };
            if argument.opaque || !flags.chars().all(|flag| "EFGPaisvwx".contains(flag)) {
                return false;
            }
            if has_pattern {
                patterns += 1;
                if arguments.next().is_none() {
                    return false;
                }
            }
        } else {
            operands += 1;
        }
    }
    // An unquoted pattern can turn into several words, which would be files.
    if patterns > 0 { operands == 0 } else { operands == 1 }
}

/// The directory a command changes to, if it does nothing else and it is known.
fn changed_directory(words: Vec<Word>) -> Option<Word> {
    let mut words = words.into_iter();
    words.next().filter(|word| word.text == "cd" && !word.opaque)?;
    let mut directory = words.next()?;
    if directory.text == "--" {
        directory = words.next()?;
    }
    let is_known = !directory.opaque
        && !directory.text.is_empty()
        && !directory.text.starts_with('-')
        && words.next().is_none();
    is_known.then_some(directory)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(command: &str) -> Option<(String, Vec<String>)> {
        let command = ParsedCommand::new(command, None)?;
        let show = |word: Word| match (word.opaque, word.home) {
            (true, _) => format!("?{}", word.text),
            (_, true) => format!("home:{}", word.text),
            _ => word.text,
        };
        Some((command.program, command.arguments.into_iter().map(show).collect()))
    }

    #[test]
    fn words() {
        let table: &[(&str, &str, &[&str])] = &[
            ("ls", "ls", &[]),
            ("  ls  -l\ta ", "ls", &["-l", "a"]),
            (r#"ls 'my files' "a b"c d\ e "#, "ls", &["my files", "a bc", "d e"]),
            (r#"ls "\"\\\$\x" ''"#, "ls", &["\"\\$\\x", ""]),
            ("ls ~ ~/x '~' a~ \\~", "ls", &["home:~", "home:~/x", "~", "a~", "~"]),
            (
                "ls ~me *.rs $X \"$X\" '$X' a{b,c}",
                "ls",
                &["?~me", "?*.rs", "?$X", "?$X", "$X", "?a{b,c}"],
            ),
            ("ls a\\\nb \\\n c", "ls", &["ab", "c"]),
            ("ls a;", "ls", &["a"]),
            ("ls a 2>/dev/null b 2>&1", "ls", &["a", "b"]),
            ("ls a 2> x", "ls", &["a"]),
            // Something in front of the command.
            ("\\ls a", "ls", &["a"]),
            ("command ls a", "ls", &["a"]),
            ("LC_ALL=C X='a b' /bin/ls a", "/bin/ls", &["a"]),
            ("sudo ls a", "ls", &["a"]),
            ("sudo -E -u me -- ls -l", "ls", &["-l"]),
            ("env A=1 ls a=1", "ls", &["a=1"]),
            ("sccache cargo build", "cargo", &["build"]),
            ("nix develop -c cargo build", "cargo", &["build"]),
            ("nix develop .#x --impure --command env A=1 ls", "ls", &[]),
            ("find . -exec x {} \\;", "find", &[".", "-exec", "x", "?{}", ";"]),
        ];
        for (command, program, arguments) in table {
            let expected = (program.to_string(), arguments.iter().map(|a| a.to_string()).collect());
            assert_eq!(parse(command), Some(expected), "{command}");
        }
    }

    #[test]
    fn more_than_one_command() {
        for command in [
            "",
            "A=1",
            "ls | wc",
            "ls |",
            "| ls",
            "ls || pwd",
            "ls | cat; pwd",
            "ls | cat && ls",
            "cd x | ls",
            "cd x || ls",
            "cd x & ls",
            "ls; pwd",
            "pwd; ls",
            "ls ;; ls",
            "ls # all",
            "nix develop cargo build",
            "nix build -c ls",
            "nix develop --ignore-environment -c ls",
            "ls &",
            "ls > x",
            "ls 1> x",
            "(ls)",
            "ls `pwd`",
            "ls $(pwd)",
            "ls\npwd",
            "ls 'a",
            "ls \"a",
            "ls a\\",
            "$LS a",
            "~/bin/ls",
            // These may not even run a command.
            "command -v ls",
            "sudo -i ls",
            "sudo -D /tmp ls",
            "env -C /tmp ls",
        ] {
            assert_eq!(parse(command), None, "{command}");
        }
    }

    #[test]
    fn changed_directories() {
        let parse = |command: &str| {
            let directory = ParsedCommand::new(command, None)?
                .directory(Some("/base/link".into()), Some("/home/me"));
            Some(directory?.to_str()?.to_owned())
        };
        for (command, directory) in [
            ("ls", "/base/link"),
            ("cd src && ls", "/base/link/src"),
            ("cd src; ls;", "/base/link/src"),
            ("cd 'my files' && cd ./x/ && ls | cat", "/base/link/my files/x"),
            ("cd .. && ls", "/base"),
            ("cd -- ../x/../y; ls", "/base/y"),
            ("cd /etc && ls", "/etc"),
            ("cd ~ && ls", "/home/me"),
            ("cd ~/x && ls", "/home/me/x"),
            ("cd '~' && ls", "/base/link/~"),
        ] {
            assert_eq!(parse(command).as_deref(), Some(directory), "{command}");
        }
        for command in [
            "cd && ls",
            "cd - && ls",
            "cd $X && ls",
            "cd a b && ls",
            "cd x | cat && ls",
            "cdx a; ls",
        ] {
            assert_eq!(parse(command), None, "{command}");
        }

        let command = ParsedCommand::new("cd x && A=1 l a | cat", None).unwrap();
        let expanded = command.with_alias("B=2 ls -l").unwrap();
        assert_eq!((expanded.name(), expanded.arguments.len()), ("ls", 2));
        assert_eq!((expanded.variable("A"), expanded.variable("B")), (Some("1"), Some("2")));
        assert_eq!((expanded.directories.len(), expanded.pipe), (1, Some(Kept::Start)));
    }

    #[test]
    fn filters() {
        for (filters, kept) in [
            ("cat", Kept::Start),
            ("/bin/cat -", Kept::Start),
            ("tee -a log $LOG", Kept::Start),
            ("head", Kept::Start),
            ("head -20", Kept::Start),
            ("head -n 20", Kept::Start),
            ("head -n20 | head --lines=-3", Kept::Start),
            ("tail -n +3", Kept::End),
            ("tail -5 | head", Kept::End),
            ("less -FRX", Kept::Some),
            ("sort -u", Kept::Some),
            ("sort | uniq | tail", Kept::Some),
            ("grep foo", Kept::Some),
            ("grep -vE --color=auto 'a|b'", Kept::Some),
            ("grep -ie foo -e $X", Kept::Some),
        ] {
            for pipe in ["|", "2>&1 |", "|&"] {
                let command = ParsedCommand::new(&format!("x y {pipe} {filters}"), None);
                let command = command.unwrap_or_else(|| panic!("{filters}"));
                assert_eq!((command.arguments.len(), command.pipe), (1, Some(kept)), "{filters}");
            }
        }
        for filters in [
            "cat -n",
            "cat x",
            "head -c 5",
            "head x",
            "tail -f",
            "less -N",
            "sort -k2",
            "sort x",
            "uniq -c",
            "grep",
            "grep -n x",
            "grep -c x",
            "grep -o x",
            "grep -C2 x",
            "grep x file",
            "grep -e x file",
            "sed s/a/b/",
            "xargs ls",
            "wc -l",
            "$PAGER",
            "cat > x",
        ] {
            let command = ParsedCommand::new(&format!("x y | {filters}"), None);
            assert!(command.is_none(), "{filters}");
        }
    }

    #[test]
    fn aliases() {
        let parse = |command, alias| ParsedCommand::new(command, Some(alias)).unwrap();
        let command = parse("  ll  src", "TZ=UTC ls -l --color=auto");
        assert_eq!((command.name(), command.variable("TZ")), ("ls", Some("UTC")));
        assert_eq!(command.arguments.len(), 3);
        assert_eq!(command.arguments[2].text, "src");
        assert_eq!(ParsedCommand::new("ll|x", Some("ls")), None);
        assert_eq!(parse("ll|cat", "ls -1").pipe, Some(Kept::Start));

        assert_eq!(first_word("  ll -a"), "ll");
        assert_eq!(first_word("ll;x"), "ll");
        assert_eq!(first_word(""), "");
    }
}
