//! Understanding command lines, as far as helpers need it.
//!
//! This is not a shell. Anything but a single plain command is given up on, and words whose
//! value only the shell knows are marked as such.

/// Commands which run the one that follows, when used without options.
const WRAPPERS: &[&str] = &["builtin", "command", "exec", "nocorrect", "noglob", "nohup", "time"];

/// A single command with its arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCommand {
    /// Variables set for this command.
    pub variables: Vec<(String, String)>,
    /// The program as it was typed, possibly with its path.
    pub program: String,
    pub arguments: Vec<Word>,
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
    /// `None` if there is more to it than one command which prints to the terminal.
    pub fn new(command: &str, alias: Option<&str>) -> Option<Self> {
        let expanded = alias.map(|alias| {
            let command = command.trim_start();
            format!("{alias}{}", &command[first_word(command).len()..])
        });
        let mut words = split(expanded.as_deref().unwrap_or(command))?.into_iter().peekable();
        let mut variables = Vec::new();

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
                    while let Some(option) = words.next_if(|word| word.text.starts_with('-')) {
                        match option.text.as_str() {
                            "-u" | "-g" => drop(words.next()?),
                            "-E" | "-H" | "-k" | "-n" | "-S" => (),
                            "--" => break,
                            // It may be a shell or another directory.
                            _ => return None,
                        }
                    }
                },
                "env" => (),
                wrapper if WRAPPERS.contains(&wrapper) => (),
                _ => {
                    let program = word.text;
                    return Some(Self { variables, program, arguments: words.collect() });
                },
            }
            if words.peek()?.text.starts_with('-') {
                return None;
            }
        }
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

/// Split a command line into words, `None` if it is not a single command.
fn split(command: &str) -> Option<Vec<Word>> {
    // It may be terminated, though.
    let command = command.trim_end();
    let command = command.strip_suffix(';').unwrap_or(command);

    let mut words = Vec::new();
    let mut word: Option<Word> = None;
    // The next word is the target of a redirection.
    let mut redirection = false;
    let mut chars = command.chars().peekable();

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

        match c {
            ' ' | '\t' => {
                if let Some(word) = word.take()
                    && !std::mem::take(&mut redirection)
                {
                    words.push(word);
                }
                continue;
            },
            '\n' | '\r' | ';' | '|' | '&' | '(' | ')' | '<' | '>' | '`' => return None,
            _ => (),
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
    Some(words)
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
            "ls | cat",
            "cd x && ls",
            "ls; pwd",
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
    fn aliases() {
        let parse = |command, alias| ParsedCommand::new(command, Some(alias)).unwrap();
        let command = parse("  ll  src", "TZ=UTC ls -l --color=auto");
        assert_eq!((command.name(), command.variable("TZ")), ("ls", Some("UTC")));
        assert_eq!(command.arguments.len(), 3);
        assert_eq!(command.arguments[2].text, "src");
        assert_eq!(ParsedCommand::new("ll|x", Some("ls")), None);

        assert_eq!(first_word("  ll -a"), "ll");
        assert_eq!(first_word("ll;x"), "ll");
        assert_eq!(first_word(""), "");
    }
}
