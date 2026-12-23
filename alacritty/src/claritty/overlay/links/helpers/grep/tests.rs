use super::*;
use crate::claritty::overlay::links::helpers::testing::{self, flat, show};

/// Output of all programs in a directory with files whose names have blanks, dashes and numbers,
/// one of them with a line that looks like it has two numbers.
const FIXTURES: &str = include_str!("fixtures.txt");

fn read(command: &str) -> Vec<String> {
    flat(&Grep, command, testing::fixture(FIXTURES, command))
}

/// What the lines are about if the readings are tried in order, with the files that exist.
fn resolved(command: &str) -> Vec<String> {
    const FILES: &[&str] = &[
        "docs/wide.txt",
        "docs/my notes.txt",
        "docs/a-1-b.txt",
        "docs/café.txt",
        "src/lib.rs",
        "src/main.rs",
        "lib.rs",
        "main.rs",
    ];
    let output = testing::fixture(FIXTURES, command);
    let lines = testing::read(&Grep, command, None, output).into_iter().flatten();
    let mut found: Vec<_> = lines
        .filter_map(|items| {
            let shown = items.iter().map(|(_, item)| show(item).replace("./", ""));
            shown.into_iter().find(|shown| {
                let path = shown.trim_start_matches('!');
                FILES.iter().any(|file| {
                    let position = path.strip_prefix(file);
                    position
                        .is_some_and(|rest| rest.chars().all(|c| c == ':' || c.is_ascii_digit()))
                })
            })
        })
        .collect();
    found.sort();
    found
}

const PLACES: [&str; 7] = [
    "!docs/a-1-b.txt:1",
    "!docs/café.txt:1",
    "!docs/my notes.txt:1",
    "!docs/wide.txt:1",
    "!src/lib.rs:12",
    "!src/main.rs:4",
    "!src/main.rs:7",
];

/// All programs find the same places, whatever they look like.
#[test]
fn flat_lines() {
    for command in [
        "grep -rn needle",
        "grep -rn needle .",
        "grep -rn needle | cat",
        "rg -n needle | cat",
        "ag needle | cat",
        "ag --nogroup needle",
    ] {
        assert_eq!(resolved(command), PLACES, "{command}");
    }
    let items = read("grep -rn needle .");
    assert!(items.contains(&"./docs/my notes.txt:1=!././docs/my notes.txt:1".into()), "{items:?}");

    // `ack` writes names that are not ASCII in another way.
    let known: Vec<_> = PLACES.into_iter().filter(|place| !place.contains('é')).collect();
    assert_eq!(resolved("ack needle | cat"), known);

    let sources = &PLACES[4..];
    for command in ["grep -n needle src/main.rs src/lib.rs", "rg --no-heading needle src"] {
        assert_eq!(resolved(command), sources, "{command}");
    }
    assert_eq!(
        resolved("cd src && grep -n needle *.rs"),
        ["!lib.rs:12", "!main.rs:4", "!main.rs:7"]
    );
    assert_eq!(resolved("grep -nH needle src/main.rs"), &sources[1..]);

    let columns = resolved("rg --vimgrep needle");
    assert_eq!(columns.len(), 7);
    assert_eq!(columns[4..], ["!src/lib.rs:12:4", "!src/main.rs:4:9", "!src/main.rs:7:16"]);
}

#[test]
fn headings() {
    for command in ["rg needle", "ag needle"] {
        let items = resolved(command);
        let (names, places): (Vec<_>, Vec<_>) = items.iter().partition(|item| !item.contains(':'));
        assert_eq!(places, PLACES.iter().collect::<Vec<_>>(), "{command}");
        assert_eq!(names.len(), 6, "{command}");
    }
    let expected = [
        "src/main.rs=!./src/main.rs",
        "4=!./src/main.rs:4",
        "7=!./src/main.rs:7",
        "src/lib.rs=!./src/lib.rs",
        "12=!./src/lib.rs:12",
    ];
    for command in
        ["rg needle src/main.rs src/lib.rs", "rg needle nope src", "rg -p needle src | cat"]
    {
        let items = read(command);
        assert_eq!(items, expected, "{command}");
    }
    assert_eq!(read("rg --column needle src")[1], "4:9=!./src/main.rs:4:9");
    assert_eq!(read("ag --column needle src")[1], "4:9=!./src/main.rs:4:9");
    assert_eq!(read("ack --column needle src")[1], "12:4=!./src/lib.rs:12:4");
    // Lines around the matches.
    for command in ["rg -C1 needle src", "ag -C1 needle src", "ack -C1 needle src"] {
        let items = read(command);
        assert!(items.contains(&"3=!./src/main.rs:3".into()), "{command}");
        assert!(items.contains(&"8=!./src/main.rs:8".into()), "{command}");
        assert!(items.contains(&"11=!./src/lib.rs:11".into()), "{command}");
    }
}

/// Without a name it is the one that was asked for.
#[test]
fn single_file() {
    let expected = ["4=!./src/main.rs:4", "7=!./src/main.rs:7"];
    for command in ["grep -n needle src/main.rs", "rg needle src/main.rs", "ag needle src/main.rs"]
    {
        assert_eq!(read(command), expected, "{command}");
    }
    assert_eq!(read("ack needle src/main.rs"), [""; 0]);
    assert_eq!(flat(&Grep, "grep -n x ~/a", "4:x"), ["4=!~/a:4"]);
    assert_eq!(flat(&Grep, "grep -n x $FILE", "4:x"), [""; 0]);
}

#[test]
fn context() {
    let lines = resolved("grep -rn -C1 needle src");
    assert_eq!(lines.len(), 8);
    assert_eq!(resolved("rg --no-heading -C1 needle src"), lines);
    assert!(lines.contains(&"!src/main.rs:3".into()) && lines.contains(&"!src/lib.rs:11".into()));
}

#[test]
fn without_numbers() {
    let files = ["!src/lib.rs", "!src/main.rs", "!src/main.rs"];
    let all = resolved("grep -r needle src docs");
    assert_eq!(all.len(), 7);
    assert_eq!(all[4..], files);
    assert_eq!(resolved("rg needle | cat"), all);
    assert_eq!(resolved("grep needle nope src/lib.rs"), files[..1]);
    // The path is only one that was asked for.
    assert_eq!(flat(&Grep, "grep -r x src", "other/x: src/y: z"), [""; 0]);
}

#[test]
fn names_and_counts() {
    for command in
        ["grep -rl needle", "rg -l needle", "ag -l needle", "ack -l needle", "rg --files"]
    {
        let items = resolved(command);
        assert_eq!(items.len(), 6, "{command}");
        assert_eq!(items[2], "!docs/my notes.txt", "{command}");
    }
    for command in ["rg -c needle", "ag -c needle"] {
        assert_eq!(resolved(command).len(), 6, "{command}");
    }
    let expected = ["src/lib.rs=!./src/lib.rs", "src/main.rs=!./src/main.rs"];
    assert_eq!(read("grep -rc needle src"), expected);
    assert_eq!(read("ack -c needle src"), expected);
    assert_eq!(read("rg --count-matches needle src").len(), 2);
    assert_eq!(read("grep -c needle src/main.rs"), [""; 0]);
}

/// Everything that is not a match.
#[test]
fn messages() {
    assert_eq!(read("rg needle blob.bin"), [""; 0]);
    for line in [
        "grep: blob.bin: binary file matches",
        "grep: ./locked: Permission denied",
        "Binary file blob.bin matches",
        "--",
        "",
    ] {
        assert_eq!(flat(&Grep, "grep -r x", line), [""; 0], "{line}");
        assert_eq!(flat(&Grep, "rg x | cat", line), [""; 0], "{line}");
    }
    let line = "blob.bin: binary file matches (found \"\\0\" byte around offset 1)";
    assert_eq!(flat(&Grep, "rg x | cat", line), [""; 0]);
}

#[test]
fn number_of_readings() {
    let line = "a:1:".repeat(100);
    let items = flat(&Grep, "grep -rn x", &line);
    assert_eq!(items.len(), MAX_READINGS);
    assert_eq!(items.last().unwrap(), "a:1=!./a:1");
}

#[test]
fn matching() {
    let matches = |command: &str| {
        ParsedCommand::new(command, None).is_some_and(|command| Grep.matches(&command))
    };
    for command in [
        "grep -rn x",
        "grep --color=auto -E 'a|b' -r src",
        "grep -A3 -B 3 -5 x y",
        "grep -rn --include='*.rs' x",
        "grep -e x a b",
        "grep $X -r .",
        "rg x",
        "rg -tf x -g '*.rs' src",
        "rg -N --no-heading x",
        "rg x | tail",
        "rg -uuu --hidden x -r y",
        "ag x src",
        "ack --type=rust x",
    ] {
        assert!(matches(command), "{command}");
    }
    for command in [
        "grep x",
        "grep -z x y",
        "grep -rZ x",
        "grep -rb x",
        "grep -rT x",
        "grep -n",
        "rg",
        "rg --json x",
        "rg -0l x",
        "rg -b x",
        "rg -N x",
        "rg --heading x | cat",
        "rg -p x | grep y",
        "rg --stats x",
        "rg --context-separator=x x",
        "rg --field-match-separator=x x",
        "RIPGREP_CONFIG_PATH=x rg x",
        "ag --vimgrep x",
        "ack --output=x x",
    ] {
        assert!(!matches(command), "{command}");
    }
}
