//! Options of commands.

use super::words::Word;

/// Whether one of these letters is among the options, on its own or combined with others.
pub(super) fn has_short(arguments: &[Word], letters: &str) -> bool {
    options(arguments).any(|option| {
        let option = option.strip_prefix('-').filter(|option| !option.starts_with('-'));
        option.is_some_and(|option| option.contains(|c| letters.contains(c)))
    })
}

/// Whether there is an option of this name, with or without a value.
pub(super) fn has_long(arguments: &[Word], name: &str) -> bool {
    options(arguments).any(|option| {
        option.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
    })
}

pub(super) fn has_flag(arguments: &[Word], letters: &str, names: &[&str]) -> bool {
    has_short(arguments, letters) || names.iter().any(|name| has_long(arguments, name))
}

fn options(arguments: &[Word]) -> impl Iterator<Item = &str> {
    let arguments = arguments.iter().map(|word| word.text.as_str());
    arguments.take_while(|text| *text != "--").filter(|text| text.starts_with('-'))
}

/// Arguments of a program, some of whose options are followed by a value.
pub(super) struct Arguments<'a, 'b> {
    words: &'a [Word],
    with_value: &'b [&'b str],
}

impl<'a, 'b> Arguments<'a, 'b> {
    pub fn new(words: &'a [Word], with_value: &'b [&'b str]) -> Self {
        Self { words, with_value }
    }

    /// What is neither an option nor the value of one.
    pub fn positional(&self) -> Vec<&'a str> {
        let mut words = self.words.iter().map(|word| word.text.as_str());
        let mut positional = Vec::new();
        while let Some(word) = words.next() {
            if word == "--" {
                positional.extend(words.by_ref());
            } else if self.with_value.contains(&word) {
                words.next();
            } else if !word.starts_with('-') || word == "-" {
                positional.push(word);
            }
        }
        positional
    }

    /// Everything from the first word on that is neither an option nor the value of one.
    pub fn command(&self) -> &'a [Word] {
        let mut index = 0;
        while let Some(word) = self.words.get(index) {
            if word.text == "--" {
                index += 1;
                break;
            } else if self.with_value.contains(&word.text.as_str()) {
                index += 2;
            } else if word.text.starts_with('-') {
                index += 1;
            } else {
                break;
            }
        }
        &self.words[index.min(self.words.len())..]
    }

    /// Value of an option, `--name value` or `--name=value`.
    pub fn value(&self, names: &[&str]) -> Option<&'a str> {
        let mut words = self.words.iter().map(|word| word.text.as_str());
        while let Some(word) = words.next() {
            if names.contains(&word) {
                return words.next();
            }
            let value = names.iter().find_map(|name| word.strip_prefix(name)?.strip_prefix('='));
            if value.is_some() {
                return value;
            }
        }
        None
    }
}
