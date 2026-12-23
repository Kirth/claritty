//! Reading the arguments of programs that follow the usual conventions.

use super::shell::Word;

/// Which options of a program have a value.
#[derive(Default)]
pub struct Values {
    /// Letters with a value, right behind them or in the next word.
    pub short: &'static str,
    /// Letters with a value that can only be right behind them.
    pub attached: &'static str,
    /// Names with a value, behind `=` or in the next word.
    pub long: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Argument<'a> {
    /// A single letter, without its value.
    Short(char),
    /// Name without the dashes, and what is behind `=`.
    Long(&'a str, Option<&'a str>),
    Operand(&'a Word),
}

/// Take arguments apart. `None` if options are not known before the shell replaced a part of them.
pub fn arguments<'a>(words: &'a [Word], values: &Values) -> Option<Vec<Argument<'a>>> {
    let mut found = Vec::new();
    let mut words = words.iter();
    while let Some(word) = words.next() {
        let text = word.text.as_str();
        if text == "--" {
            found.extend(words.by_ref().map(Argument::Operand));
        } else if let Some(option) = text.strip_prefix("--") {
            let (name, value) = match option.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None if word.opaque => return None,
                None => (option, None),
            };
            if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
                return None;
            }
            if value.is_none() && values.long.contains(&name) {
                words.next()?;
            }
            found.push(Argument::Long(name, value));
        } else if let Some(flags) = text.strip_prefix('-').filter(|flags| !flags.is_empty()) {
            let mut flags = flags.chars();
            while let Some(flag) = flags.next() {
                found.push(Argument::Short(flag));
                if values.attached.contains(flag) {
                    break;
                }
                if values.short.contains(flag) {
                    if flags.as_str().is_empty() {
                        words.next()?;
                    }
                    break;
                }
                if word.opaque && !flag.is_ascii_alphanumeric() {
                    return None;
                }
            }
        } else {
            found.push(Argument::Operand(word));
        }
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claritty::overlay::links::helpers::ParsedCommand;

    #[test]
    fn conventions() {
        let values = Values { short: "e", attached: "u", long: &["glob"] };
        let read = |command: &str| {
            let command = ParsedCommand::new(command, None).unwrap();
            let arguments = arguments(&command.arguments, &values)?;
            let show = |argument| match argument {
                Argument::Short(flag) => format!("-{flag}"),
                Argument::Long(name, value) => format!("--{name}={}", value.unwrap_or_default()),
                Argument::Operand(word) => word.text.clone(),
            };
            Some(arguments.into_iter().map(show).collect::<Vec<_>>().join(" "))
        };
        assert_eq!(read("x -ab c -d").as_deref(), Some("-a -b c -d"));
        assert_eq!(read("x -aex c -e d - e").as_deref(), Some("-a -e c -e - e"));
        assert_eq!(
            read("x --a=b --glob c --glob=d e").as_deref(),
            Some("--a=b --glob= --glob=d e")
        );
        assert_eq!(read("x -auno b").as_deref(), Some("-a -u b"));
        assert_eq!(read("x -a -- -b --c").as_deref(), Some("-a -b --c"));
        assert_eq!(
            read("x --glob=*.rs -e*.rs -e *.rs *.rs").as_deref(),
            Some("--glob=*.rs -e -e *.rs")
        );
        assert_eq!(read("x --$X"), None);
        assert_eq!(read("x -a$X"), None);
        assert_eq!(read("x -e"), None);
    }
}
