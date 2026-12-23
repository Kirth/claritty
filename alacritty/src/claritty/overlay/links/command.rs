//! Command lines put at the prompt.
//!
//! Terminal output is untrusted, and so are the names of files. All text that goes to the shell
//! from here is a fixed template, or one from the user's configuration, with a single path
//! quoted by [`quote`] and numbers. The layer lets two of the fixed templates run, `cd` and `ls -l`.

use std::path::Path;

use log::warn;

use crate::claritty::overlay::links::entity::Position;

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
