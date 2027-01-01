//! What commands do with their arguments.

use std::ops::Range;

/// What a command takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takes {
    Files,
    /// Files, after a number of other arguments.
    FilesAfter(usize),
    Directories,
    /// A single directory. The next argument may already be typed when there is nothing of it yet.
    Directory,
    /// Something on another machine, or in a container.
    Elsewhere,
}

/// Commands whose arguments are paths even if they do not look like it.
const COMMANDS: &[(&str, Takes)] = &[
    (".", Takes::Files),
    ("awk", Takes::FilesAfter(1)),
    ("bat", Takes::Files),
    ("batcat", Takes::Files),
    ("bzip2", Takes::Files),
    ("cat", Takes::Files),
    ("cd", Takes::Directory),
    ("chgrp", Takes::FilesAfter(1)),
    ("chmod", Takes::FilesAfter(1)),
    ("chown", Takes::FilesAfter(1)),
    ("cmp", Takes::Files),
    ("code", Takes::Files),
    ("cp", Takes::Files),
    ("diff", Takes::Files),
    ("du", Takes::Files),
    ("emacs", Takes::Files),
    ("eza", Takes::Files),
    ("file", Takes::Files),
    ("gunzip", Takes::Files),
    ("gzip", Takes::Files),
    ("head", Takes::Files),
    ("hx", Takes::Files),
    ("install", Takes::Files),
    ("less", Takes::Files),
    ("ln", Takes::Files),
    ("ls", Takes::Files),
    ("md5sum", Takes::Files),
    ("micro", Takes::Files),
    ("mkdir", Takes::Files),
    ("more", Takes::Files),
    ("mosh", Takes::Elsewhere),
    ("mv", Takes::Files),
    ("nano", Takes::Files),
    ("nvim", Takes::Files),
    ("open", Takes::Files),
    ("pushd", Takes::Directory),
    ("readlink", Takes::Files),
    ("realpath", Takes::Files),
    ("rm", Takes::Files),
    ("rmdir", Takes::Directories),
    ("rsync", Takes::Files),
    ("scp", Takes::Files),
    ("sha256sum", Takes::Files),
    ("shred", Takes::Files),
    ("source", Takes::Files),
    ("ssh", Takes::Elsewhere),
    ("stat", Takes::Files),
    ("tail", Takes::Files),
    ("tar", Takes::Files),
    ("tee", Takes::Files),
    ("touch", Takes::Files),
    ("tree", Takes::Files),
    ("unzip", Takes::Files),
    ("vi", Takes::Files),
    ("view", Takes::Files),
    ("vim", Takes::Files),
    ("vimdiff", Takes::Files),
    ("wc", Takes::Files),
    ("xdg-open", Takes::Files),
    ("xz", Takes::Files),
    ("zcat", Takes::Files),
    ("zless", Takes::Files),
];

/// Words in front of a command, with their options that take a value.
const PREFIXES: &[(&str, &[&str])] = &[
    ("!", &[]),
    ("and", &[]),
    ("begin", &[]),
    ("builtin", &[]),
    ("command", &[]),
    ("do", &[]),
    ("doas", &["-u", "-C"]),
    ("elif", &[]),
    ("else", &[]),
    ("env", &["-u", "--unset"]),
    ("exec", &["-a"]),
    ("if", &[]),
    ("nice", &["-n"]),
    ("nocorrect", &[]),
    ("noglob", &[]),
    ("nohup", &[]),
    ("not", &[]),
    ("or", &[]),
    ("sudo", &["-u", "-g", "-p", "-C", "-r", "-t", "-T", "-U", "--user", "--group"]),
    ("then", &[]),
    ("time", &[]),
    ("until", &[]),
    ("while", &[]),
    ("{", &[]),
];

/// Commands that change the directory for those behind them.
const MOVING: &[&str] = &["cd", "pushd", "popd", "z", "zi", "eval", "source", "."];

/// Options whose value is not a file, for commands which take files.
const COUNTS: &[(&str, &[&str])] = &[
    ("head", &["-n", "-c"]),
    ("tail", &["-n", "-c"]),
    ("du", &["-d", "-t"]),
    ("tree", &["-L"]),
    ("install", &["-m", "-o", "-g"]),
    ("mkdir", &["-m"]),
];

/// Commands that run others elsewhere if this is among their arguments.
const EXEC: &[&str] = &["kubectl", "docker", "podman", "nerdctl"];

/// The command itself, without the directory it is in.
fn base_name(command: &str) -> &str {
    command.rsplit('/').next().unwrap_or(command)
}

fn find<T: Copy>(table: &[(&str, T)], name: &str) -> Option<T> {
    table.iter().find(|(entry, _)| *entry == name).map(|(_, value)| *value)
}

/// It is not clear what the command is, or where it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unclear;

/// Whether other commands may run in another directory after this one.
pub fn is_moving(words: &[String]) -> bool {
    match command(words) {
        Ok(command) => command.is_some_and(|(name, _)| MOVING.contains(&name)),
        Err(Unclear) => true,
    }
}

/// The command in a list of words, and its arguments. `None` if it is yet to come.
pub fn command(words: &[String]) -> Result<Option<(&str, &[String])>, Unclear> {
    let mut rest = words;
    let mut options: &[&str] = &[];
    loop {
        let Some((word, behind)) = rest.split_first() else { return Ok(None) };
        rest = behind;
        if options.contains(&word.as_str()) {
            rest = rest.get(1..).ok_or(Unclear)?;
        } else if word.starts_with('-') {
            // Those of `sudo` and `env` which run it in another directory.
            if matches!(word.as_str(), "-D" | "-R" | "-S" | "-C" | "-i" | "-s")
                || word.starts_with("--ch")
            {
                return Err(Unclear);
            }
        } else if is_assignment(word) {
            continue;
        } else if let Some(values) = find(PREFIXES, base_name(word)) {
            options = values;
        } else {
            return Ok(Some((base_name(word), rest)));
        }
    }
}

/// Where the command is in a line, behind assignments and words like `sudo`. This is for showing
/// it: what is not understood counts as a command.
pub fn command_word(line: &str) -> Option<Range<usize>> {
    let mut options: &[&str] = &[];
    let mut is_value = false;
    for range in words(line) {
        let word = &line[range.clone()];
        if std::mem::take(&mut is_value) || is_assignment(word) {
            continue;
        } else if word.starts_with('-') {
            is_value = options.contains(&word);
        } else if let Some(values) = find(PREFIXES, base_name(word)) {
            options = values;
        } else {
            return Some(range);
        }
    }
    None
}

/// The words of a line with their quotes, as far as needed.
fn words(line: &str) -> impl Iterator<Item = Range<usize>> + '_ {
    let mut start = 0;
    std::iter::from_fn(move || {
        start += line[start..].find(|c: char| !c.is_whitespace())?;
        let mut quote = None;
        let mut is_escaped = false;
        let end = line[start..].find(|c: char| {
            if std::mem::take(&mut is_escaped) {
                return false;
            }
            match (quote, c) {
                (Some(open), c) if c == open => quote = None,
                (Some('\''), _) => (),
                (_, '\\') => is_escaped = true,
                (None, '\'' | '"') => quote = Some(c),
                (None, c) => return c.is_whitespace() || ";|&".contains(c),
                _ => (),
            }
            false
        });
        // What separates commands is not a word, but may be all there is.
        let end = match end {
            Some(0) => start + 1,
            Some(length) => start + length,
            None => line.len(),
        };
        let range = start..end;
        start = end;
        Some(range)
    })
}

/// `NAME=VALUE`.
pub fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || "_+".contains(c))
    })
}

/// What the next argument of a command is, `None` if there is no telling. Ignores the arguments
/// after which it is something else.
pub fn next_argument(command: &str, arguments: &[String]) -> Option<Takes> {
    if EXEC.contains(&command) && arguments.iter().any(|word| word == "exec" || word == "run") {
        return Some(Takes::Elsewhere);
    }
    let takes = find(COMMANDS, command)?;
    if let Some(last) = arguments.last()
        && find(COUNTS, command).is_some_and(|options| options.contains(&last.as_str()))
    {
        return None;
    }
    let count = arguments.iter().filter(|word| !word.starts_with('-')).count();
    match takes {
        Takes::FilesAfter(skipped) if count < skipped => None,
        Takes::FilesAfter(_) => Some(Takes::Files),
        Takes::Directory if count > 0 => None,
        takes => Some(takes),
    }
}
