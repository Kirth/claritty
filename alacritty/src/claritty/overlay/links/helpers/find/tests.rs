use super::*;
use crate::claritty::overlay::links::helpers::testing::{self, flat, show};

/// Output of `find`, `fd` and `tree` for the same directory, with names that have blanks, quotes,
/// an arrow and a line break in them.
const FIXTURES: &str = include_str!("fixtures.txt");

fn read(command: &str) -> Vec<String> {
    let helper: &dyn Helper = if command.contains("tree") { &Tree } else { &Find };
    flat(helper, command, testing::fixture(FIXTURES, command))
}

fn paths(command: &str) -> Vec<String> {
    let items = read(command);
    let mut paths: Vec<_> = items
        .iter()
        .map(|item| {
            item.rsplit_once('=').unwrap().1.replace("./", "").trim_end_matches('/').to_owned()
        })
        .collect();
    paths.sort();
    paths
}

#[test]
fn find_lines() {
    let everything = paths("find");
    assert_eq!(everything[0], ".");
    assert!(everything.contains(&"my files/sub dir/y".into()));
    assert!(everything.contains(&"docs/arrow -> x".into()));
    assert_eq!(paths("find . -maxdepth 1 | head -3"), [".", "broken", "docs"]);

    // What was not asked for is a message, or the rest of a name with a line break.
    let items = read("find nope src");
    assert_eq!(items[0], "src=./src");
    assert_eq!(items[2], "src/bin/tool.rs=./src/bin/tool.rs");
    assert!(items.iter().all(|item| item.starts_with("src")));

    assert_eq!(flat(&Find, "find ~/x -name y", "/home/me/x/y\nx/y"), ["/home/me/x/y=/home/me/x/y"]);
    assert_eq!(flat(&Find, "find a/ -type f", "a/b\nab"), ["a/b=./a/b"]);
    assert_eq!(flat(&Find, "find -L *", "a/b"), ["a/b=./a/b"]);
}

#[test]
fn fd_lines() {
    let found = paths("fd");
    // All but the directory itself, and what is hidden. The name with a line break is escaped.
    let everything = paths("find").into_iter().filter(|path| path != "." && !path.contains("new"));
    let known = found.iter().filter(|path| !path.contains("new"));
    assert_eq!(
        known.collect::<Vec<_>>(),
        everything.collect::<Vec<_>>().iter().collect::<Vec<_>>()
    );

    assert_eq!(read("fd main src/"), ["src/main.rs=./src/main.rs"]);
    let path = "/tmp/claritty-fixture/demo/src/main.rs";
    assert_eq!(read("fd -a main"), [format!("{path}={path}")]);
    assert_eq!(read("cd src && fd . ..")[0], "../broken=./../broken");
    assert_eq!(read("fd . nope"), [""; 0]);
    assert_eq!(read("fd -e rs").len(), 3);
}

#[test]
fn fd_details() {
    assert_eq!(read("fd -l tool"), ["./src/bin/tool.rs=././src/bin/tool.rs"]);
    let quoted = read("fd -l . docs");
    assert_eq!(quoted[0], "'docs/a b.txt'=./docs/a b.txt");
    assert_eq!(quoted[1], "'docs/arrow -> x'=./docs/arrow -> x");
    assert_eq!(quoted.len(), 5);
    let plain = read("fd -l . docs | cat");
    assert_eq!(plain[0], "docs/a b.txt=./docs/a b.txt");
}

#[test]
fn trees() {
    // Every line has a reading that is right, apart from names that are escaped.
    let known = paths("find");
    for command in ["tree", "tree -F", "tree -a src docs", "tree -f src", "tree src | cat"] {
        let output = testing::fixture(FIXTURES, command);
        let mut count = 0;
        for (line, items) in output.lines().zip(testing::read(&Tree, command, None, output)) {
            let items = items.unwrap();
            let found = items.iter().any(|(_, item)| {
                let path = show(item).replace("./", "");
                known.iter().any(|known| known == path.trim_end_matches('/'))
            });
            let is_known = line.contains(['─', '│']) && !line.contains('\\');
            assert!(found || !is_known, "{command}: {line} {items:?}");
            count += usize::from(found);
        }
        assert!(count >= 9, "{command}: {count}");
    }

    let items = read("tree");
    assert!(items.contains(&"y=././my files/sub dir/y".into()), "{items:?}");
    // It could be a link or not.
    assert!(items.contains(&"arrow -> x=././docs/arrow -> x".into()));
    assert!(items.contains(&"link.rs=././link.rs".into()));
    assert!(items.contains(&"locked=././locked".into()));
    assert!(!items.iter().any(|item| item.contains("directories")));
    assert_eq!(read("cd src && tree ../docs")[1], "a b.txt=./../docs/a b.txt");
    let root = "/tmp/claritty-fixture/demo/src/bin";
    assert_eq!(read(&format!("tree {root}"))[1], format!("tool.rs={root}/tool.rs"));
    assert_eq!(read("tree nope"), [""; 0]);
}

/// Without all of the directories above there is no path.
#[test]
fn incomplete_trees() {
    let tree = ".\n├── a\n│   └── b\n│       └── c\n└── d";
    let items = |tree: &str| flat(&Tree, "tree", tree).join(" ");
    assert_eq!(items(tree), ".=./. a=././a b=././a/b c=././a/b/c d=././d");
    assert_eq!(items(&tree.replace("│   └── b\n", "")), ".=./. a=././a d=././d");
    assert_eq!(items(&tree[2..]), "");
    assert_eq!(items(&tree.replace("├── a", "├── a\\b")), ".=./. d=././d");
}

#[test]
fn matching() {
    let matches = |command: &str| {
        let command = ParsedCommand::new(command, None);
        command.is_some_and(|command| Find.matches(&command) || Tree.matches(&command))
    };
    for command in [
        "find",
        "find . -name '*.rs' -not -path './x/*'",
        "find -L src docs \\( -name a -o -name b \\) -print",
        "find . | grep x | sort",
        "fd -e rs -E target",
        "fdfind x src",
        "fd -HI x",
        "fd -l x",
        "tree -L 2 -I target",
        "tree | head -5",
    ] {
        assert!(matches(command), "{command}");
    }
    for command in [
        "find . -ls",
        "find . -print0",
        "find . -printf '%f\\n'",
        "find . -exec ls {} \\;",
        "fd -x ls",
        "fd -0 x",
        "fd --format '{/}'",
        "fd --base-directory src x",
        "fd -l x | grep x -c",
        "tree -i",
        "tree -s",
        "tree -Q",
        "tree -J",
        "tree | grep x",
        "tree | tail",
    ] {
        assert!(!matches(command), "{command}");
    }
}
