//! Tests for completing paths: what the terminal reads is what was typed, and what it types is
//! understood by real shells.

use claritty_core::completion::{Entry, Insertion, Word};

use super::scopes::{for_all_shells, output, run, start};
use super::*;

/// Names with everything that means something to a shell.
const NAMES: [&str; 17] = [
    "plain.txt",
    "two  words",
    "it's",
    "say \"hi\"",
    "$HOME",
    "a;b|c&d",
    "(a)[b]{c}",
    "#hash",
    "~tilde",
    "=equals",
    "star*?",
    "back`tick",
    "less<more>",
    "back\\slash",
    "caret^%1",
    "wow!wow",
    "日本 語é",
];

fn file(name: &str) -> Entry {
    Entry { name: name.into(), is_directory: false, is_link: false, size: None, modified: None }
}

/// The line as the terminal sees it, once it is what it should be.
fn wait_for_line(session: &mut Session, expected: &str) {
    session.settle(expected, |session| {
        session.term.typed_line().is_some_and(|line| line.text == expected)
    });
}

fn typed(insertion: &Insertion) -> String {
    "\x7f".repeat(insertion.delete.chars().count()) + &insertion.text
}

/// Take an entry while `line` is typed. Returns the line it becomes, `None` if it is not offered.
fn accept(session: &mut Session, line: &str, entry: &Entry) -> Option<String> {
    let word = Word::parse(line).unwrap_or_else(|| panic!("{line}"));
    let insertion = word.insert(entry)?;
    session.send(line);
    wait_for_line(session, line);
    session.send(&typed(&insertion));
    Some(word.line_after(&insertion))
}

fn shell_home(rc: &str) -> Home {
    let startup = match rc {
        // Nothing is suggested.
        ".config/fish/config.fish" => "set -g fish_autosuggestion_enabled 0\n",
        _ => "",
    };
    Home::new(&[(rc, startup)])
}

#[test]
fn accepted_names_arrive() {
    for_all_shells(|shell, rc| {
        let home = shell_home(rc);
        let Some(mut session) = start(shell, &home, &[]) else { return };
        let mut count = 0;
        for name in NAMES {
            // What is typed is the start of the name, or it is not in it like that.
            for word in ["./", "'./", "\"./", "./X", "'./X y", "\"./é", r"./X\ y", "~/", "'a b'/"]
            {
                let line = format!("printf '<%s>\\n' {word}");
                let Some(expected) = accept(&mut session, &line, &file(name)) else {
                    // Only where shells disagree.
                    assert!(word.starts_with(['\'', '"']), "{shell}: {line} {name}");
                    assert!(name.contains(['\\', '!', '`']), "{shell}: {line} {name}");
                    session.send("\x15");
                    continue;
                };
                wait_for_line(&mut session, &expected);
                let block = run(&mut session, "");
                let directory = match word {
                    "~/" => format!("{}/", home.path().display()),
                    "'a b'/" => "a b/".into(),
                    _ => "./".into(),
                };
                let what = format!("{shell}: {expected}");
                assert_eq!(output(&session, &block), format!("<{directory}{name}>"), "{what}");
                count += 1;
            }
        }
        println!("{shell}: {count}");
    });
}

/// Directories are entered one after the other, with quotes open in between.
#[test]
fn directories_are_continued() {
    for_all_shells(|shell, rc| {
        let home = shell_home(rc);
        let path = "it's a/b $x/日本/c d.txt";
        let Some(mut session) = start(shell, &home, &[]) else { return };
        for open in ["", "'", "\""] {
            let mut line = format!("printf '<%s>\\n' {open}./");
            session.send(&line);
            let mut parts = path.split('/').peekable();
            while let Some(name) = parts.next() {
                wait_for_line(&mut session, &line);
                let word = Word::parse(&line).unwrap();
                let entry = Entry { is_directory: parts.peek().is_some(), ..file(name) };
                let insertion = word.insert(&entry).unwrap();
                session.send(&typed(&insertion));
                line = word.line_after(&insertion);
            }
            wait_for_line(&mut session, &line);
            let block = run(&mut session, "");
            assert_eq!(output(&session, &block), format!("<./{path}>"), "{shell}: {line}");
        }
    });
}

/// Suggestions, words behind the cursor and long lines.
#[test]
fn lines_are_read() {
    for_all_shells(|shell, rc| {
        let home = shell_home(rc);
        let Some(mut session) = start(shell, &home, &[]) else { return };
        // It takes several rows, and ends in the last column in one of these.
        for length in [240, 241, 242, 243, 244, 245, 246, 247, 248, 249, 250, 600] {
            let line = format!("cat {}/x", "a".repeat(length));
            session.send(&line);
            wait_for_line(&mut session, &line);
            session.send("\x15");
            session.settle("empty", |session| session.term.prompt_input_is_empty() == Some(true));
        }

        // In front of another word, and then in the middle of one.
        session.send("cat a/b cd\x02\x02\x02");
        wait_for_line(&mut session, "cat a/b");
        session.send("\x02");
        session.settle("in a word", |session| session.term.typed_line().is_none());
        session.send("\x05\x15");
        session.settle("empty", |session| session.term.prompt_input_is_empty() == Some(true));

        // Several lines.
        if shell != "fish" {
            session.send("echo 'a\r");
            session.settle("continued", |session| {
                session.screen().iter().any(|row| row.starts_with("quote>") || row == ">")
            });
            session.send("cat a/b");
            session.settle("second line", |session| {
                session.screen().iter().any(|row| row.ends_with("cat a/b"))
            });
            assert_eq!(session.term.typed_line(), None, "{shell}");
            session.send("\x03");
        }
    });
}

#[test]
fn suggestions_are_not_typed() {
    let home = Home::new(&[(".config/fish/config.fish", "")]);
    let Some(mut session) = start("fish", &home, &[]) else { return };
    run(&mut session, "echo a/bcdef");
    session.send("echo a/b");
    session.settle("a suggestion", |session| {
        session.screen().iter().filter(|row| row.ends_with("echo a/bcdef")).count() == 2
    });
    assert_eq!(session.term.typed_line().map(|line| line.text).as_deref(), Some("echo a/b"));
}
